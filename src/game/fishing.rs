//! Auto-fish: watches the Pods' fishing state machine and acts like the player would.
//!
//! The Pod's fishing state (`pod + 0x3E24`, read from the game's own "press" function):
//! 1 idle, 2→3..7 casting and waiting, 10/11 nibbles, 20–29 a bite (the window to press),
//! 30→31..41 hooked and reeling, 50..53 the catch, 60/61 and 70/71 reeling in empty.
//! Pressing during a bite sets 30; casting sets 2 with the target point at `pod + 0x3E30`
//! (which stays there after a cast, so a recast can reuse it).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use super::process::Process;
use super::sigs::Sigs;

/// Pods are entities with this object id.
const POD_OBJ_ID: u32 = 0x33001;
const INFO_OBJ_ID: u64 = 0x28;
const INFO_ENTITY: u64 = 0x60;
const ENT_POS: u64 = 0x50;

const STATE_IDLE: i32 = 1;
const STATE_CAST: i32 = 2;
const STATE_HOOKED: i32 = 30;
const STATE_CAUGHT: i32 = 53;

/// How long after a catch the line is cast again.
const RECAST_DELAY: Duration = Duration::from_millis(1500);
/// The player must stay this close to where the last cast started for a recast.
const RECAST_RADIUS: f32 = 1.0;

#[derive(Clone, Debug)]
pub enum Event {
    Caught,
    Recast,
}

#[derive(Default)]
struct Pod {
    prev: i32,
    cast_from: Option<[f32; 3]>,
    recast_at: Option<Instant>,
}

pub struct Monitor {
    state_off: u64,
    player_handle: u64,
    handle_count: u64,
    handle_table: u64,
    pods: HashMap<u64, Pod>,
    next_scan: Instant,
}

impl Monitor {
    pub fn new(p: &Process, sigs: &Sigs) -> Option<Self> {
        let press = sigs.fish_press?;
        // `mov eax,[rcx+disp32]` at the start of the press function: disp32 is the state.
        let state_off = p.u32(press + 2)? as u64;
        Some(Self {
            state_off,
            player_handle: sigs.player_handle?,
            handle_count: sigs.handle_count?,
            handle_table: sigs.handle_table?,
            pods: HashMap::new(),
            next_scan: Instant::now(),
        })
    }

    pub fn tick(&mut self, p: &Process, recast: bool) -> Vec<Event> {
        let mut events = Vec::new();
        if Instant::now() >= self.next_scan {
            self.scan(p);
            self.next_scan = Instant::now() + Duration::from_secs(2);
        }
        let player = self.player_pos(p);
        let off = self.state_off;
        self.pods.retain(|&ent, pod| {
            let Some(state) = p.i32(ent + off) else {
                return false; // entity gone
            };
            if !(0..=0x47).contains(&state) {
                return false; // not a fishing state machine
            }
            // A bite: press, like the player would.
            if (20..=29).contains(&state) {
                p.write(ent + off, &STATE_HOOKED.to_le_bytes());
            }
            // A cast just started (the cast state itself lasts under a frame).
            if (2..=5).contains(&state) && !(2..=5).contains(&pod.prev) {
                pod.cast_from = player;
            }
            // A catch just finished.
            if pod.prev == STATE_CAUGHT && (state == 0 || state == STATE_IDLE) {
                events.push(Event::Caught);
                if recast {
                    pod.recast_at = Some(Instant::now() + RECAST_DELAY);
                }
            }
            if let Some(at) = pod.recast_at {
                if Instant::now() >= at {
                    pod.recast_at = None;
                    let still = matches!((pod.cast_from, player), (Some(a), Some(b)) if distance(a, b) <= RECAST_RADIUS);
                    if state == STATE_IDLE && still {
                        p.write(ent + off, &STATE_CAST.to_le_bytes());
                        events.push(Event::Recast);
                    }
                }
            }
            pod.prev = state;
            true
        });
        events
    }

    /// Finds the Pods.
    fn scan(&mut self, p: &Process) {
        let (Some(count), Some(table)) = (p.u32(self.handle_count), p.u64(self.handle_table))
        else {
            return;
        };
        if count == 0 || count > 65536 {
            return;
        }
        let Some(raw) = p.read_vec(table, count as usize * 16) else {
            return;
        };
        for e in raw.as_chunks::<16>().0 {
            let handle = u32::from_le_bytes(e[0..4].try_into().unwrap());
            let info = u64::from_le_bytes(e[8..16].try_into().unwrap());
            if handle == 0 || info == 0 {
                continue;
            }
            if p.u32(info + INFO_OBJ_ID) != Some(POD_OBJ_ID) {
                continue;
            }
            if let Some(ent) = p.u64(info + INFO_ENTITY).filter(|&e| e != 0) {
                self.pods.entry(ent).or_default();
            }
        }
    }

    fn player_pos(&self, p: &Process) -> Option<[f32; 3]> {
        let handle = p.u32(self.player_handle)?;
        let table = p.u64(self.handle_table)?;
        let info = p.u64(table + ((handle >> 8) & 0xFFFF) as u64 * 16 + 8)?;
        let ent = p.u64(info + INFO_ENTITY).filter(|&e| e != 0)?;
        let raw = p.read::<12>(ent + ENT_POS)?;
        Some([
            f32::from_le_bytes(raw[0..4].try_into().unwrap()),
            f32::from_le_bytes(raw[4..8].try_into().unwrap()),
            f32::from_le_bytes(raw[8..12].try_into().unwrap()),
        ])
    }
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}
