//! One station at a time drives a channel: the one that has its hand.
//!
//! The first command on air that comes from a station (`crate::stations`)
//! takes a free channel; the commands of another station are then refused,
//! until it takes the hand over (nothing changes on air; the zones other
//! people held are freed). Kept in memory.
//! API keys, MOS, programmed takes and the engine neither take a hand nor
//! are stopped by one.

use std::collections::BTreeMap;
use std::sync::Mutex;

use serde::Serialize;

use crate::antenna::{Actor, ActorKind};
use crate::state::{now_ms, AppState, Event};

/// The station that drives a channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Hand {
    pub id: String,
    pub name: String,
}

/// The end of the message of a command refused: another station has the hand.
pub const HELD: &str = "has control of this channel";

/// Who drives each channel.
#[derive(Default)]
pub struct Hands(Mutex<BTreeMap<String, Hand>>);

impl Hands {
    fn map(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Hand>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn list(&self) -> BTreeMap<String, Hand> {
        self.map().clone()
    }

    /// `me` commands `channel`: its own, or free (true: taken now). Err: who has it.
    pub fn claim(&self, channel: &str, me: &Hand) -> Result<bool, Hand> {
        let mut map = self.map();
        match map.get(channel) {
            Some(h) if h.id != me.id => Err(h.clone()),
            Some(h) if h == me => Ok(false),
            // Free, or the station has another name now.
            _ => {
                map.insert(channel.into(), me.clone());
                Ok(true)
            }
        }
    }

    /// `me` takes `channel`: who had it.
    pub fn take(&self, channel: &str, me: &Hand) -> Option<Hand> {
        self.map().insert(channel.into(), me.clone())
    }
}

impl AppState {
    fn tell_hand(&self, channel: &str, hand: Hand) {
        let _ = self.events.send(Event::Hand {
            channel_id: channel.into(),
            hand,
        });
    }

    /// A command on air of `me`: refused while another station has the hand.
    pub fn claim_hand(&self, channel: &str, me: Hand) -> Result<(), String> {
        match self.hands.claim(channel, &me) {
            Ok(new) => {
                if new {
                    self.tell_hand(channel, me);
                }
                Ok(())
            }
            Err(h) => Err(format!("{} {HELD}", h.name)),
        }
    }

    /// `me` takes the hand, `actor` being there: told to the pages, written to the as-run log.
    pub fn take_hand(&self, channel: &str, me: Hand, actor: &Actor) {
        let before = self.hands.take(channel, &me);
        if before.as_ref() == Some(&me) {
            return;
        }
        self.tell_hand(channel, me.clone());
        let Some(ch) = self.channel(channel) else {
            return;
        };
        // The zones go with it: those the others held are free.
        if ch.ops.release_absent(&|u| u == actor.id) {
            let _ = self.events.send(Event::ZoneLocks {
                channel_id: channel.into(),
                locks: ch.ops.locks(),
                taken_from: None,
            });
        }
        let project = ch.loaded.get();
        crate::asrun::record(
            self,
            crate::asrun::Entry {
                at: now_ms(),
                channel_id: channel.into(),
                channel_name: ch.config.load().name.clone(),
                project_id: project.as_ref().map(|p| p.id.clone()).unwrap_or_default(),
                project_name: project.map(|p| p.name.clone()).unwrap_or_default(),
                action: "hand".into(),
                label: me.name,
                zone: String::new(),
                actor: actor.clone(),
                values: BTreeMap::new(),
                detail: before.map(|h| h.name).unwrap_or_default(),
            },
        );
    }
}

/// The hand is a matter of people: the others drive without it.
pub fn concerns(actor: &Actor) -> bool {
    actor.kind == ActorKind::User
}

#[cfg(test)]
mod tests {
    use super::*;

    fn station(id: &str) -> Hand {
        Hand {
            id: id.into(),
            name: format!("Poste {id}"),
        }
    }

    #[test]
    fn one_station_at_a_time_has_a_channel() {
        let hands = Hands::default();
        let (a, b) = (station("a"), station("b"));
        // Free: the first command takes it.
        assert_eq!(hands.claim("main", &a), Ok(true));
        assert_eq!(hands.claim("main", &a), Ok(false));
        assert_eq!(hands.claim("main", &b), Err(a.clone()));
        // Another channel is free.
        assert_eq!(hands.claim("aux", &b), Ok(true));
        // Taken over: the first one is refused in turn.
        assert_eq!(hands.take("main", &b), Some(a.clone()));
        assert_eq!(hands.claim("main", &a), Err(b.clone()));
        assert_eq!(hands.claim("main", &b), Ok(false));
        assert_eq!(hands.list().len(), 2);
    }

    #[test]
    fn a_station_renamed_keeps_its_channels() {
        let hands = Hands::default();
        hands.take("main", &station("a"));
        let renamed = Hand {
            id: "a".into(),
            name: "Régie".into(),
        };
        assert_eq!(hands.claim("main", &renamed), Ok(true));
        assert_eq!(hands.list()["main"].name, "Régie");
    }
}
