//! Match OpenCode 1.1.3's Identifier.descending("session") in
//! packages/opencode/src/id/id.ts. The timestamp prefix sorts in reverse
//! creation order, while the suffix keeps IDs distinct across processes.

use std::{
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};

const BASE62: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
pub const WIDTH: usize = 30;

pub fn parse_id(value: &str) -> Result<String, &'static str> {
    let bytes = value.as_bytes();
    if bytes.len() == WIDTH
        && bytes.starts_with(b"ses_")
        && bytes[4..16]
            .iter()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && bytes[16..].iter().all(u8::is_ascii_alphanumeric)
    {
        Ok(value.to_owned())
    } else {
        Err("Expected a ses_ ID from cat list or /sessions")
    }
}

#[derive(Default)]
struct Counter {
    millis: u64,
    sequence: u64,
}

impl Counter {
    fn prefix(&mut self, millis: u64) -> u64 {
        if millis != self.millis {
            self.millis = millis;
            self.sequence = 0;
        }
        self.sequence += 1;
        // OpenCode packs the millisecond counter into the low 12 bits,
        // complements the value, then writes only its low six bytes.
        !((millis << 12).wrapping_add(self.sequence)) & 0xffff_ffff_ffff
    }
}

pub fn generate() -> Result<String> {
    let millis = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    generate_at(millis.try_into()?)
}

pub(super) fn generate_at(millis: u64) -> Result<String> {
    static COUNTER: Mutex<Counter> = Mutex::new(Counter {
        millis: 0,
        sequence: 0,
    });
    let prefix = COUNTER.lock().unwrap().prefix(millis);
    let mut bytes = [0u8; 14];
    getrandom::fill(&mut bytes).context("Could not generate session ID")?;
    let mut id = format!("ses_{prefix:012x}");
    for byte in bytes {
        id.push(BASE62[usize::from(byte) % BASE62.len()] as char);
    }
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_match_opencode_for_same_and_next_millisecond() {
        // Checked against Identifier.create("session", true, timestamp).
        let mut counter = Counter::default();
        assert_eq!(counter.prefix(1_700_000_000_123), 0x4301a9784ffe);
        assert_eq!(counter.prefix(1_700_000_000_123), 0x4301a9784ffd);
        assert_eq!(counter.prefix(1_700_000_000_124), 0x4301a9783ffe);
    }

    #[test]
    fn accepts_generated_and_opencode_ids_but_rejects_serials_and_malformed_input() -> Result<()> {
        let id = generate()?;
        assert_eq!(parse_id(&id), Ok(id.clone()));
        assert_ne!(id, generate()?);
        assert!(parse_id("ses_4301a9784ffeBcGOubQ7O2HF77").is_ok());
        for invalid in [
            "1",
            "ses_",
            "msg_4301a9784ffeBcGOubQ7O2HF77",
            "ses_z301a9784ffeBcGOubQ7O2HF77",
            "ses_4301a9784ffeBcGOubQ7O2HF7!",
        ] {
            assert!(parse_id(invalid).is_err());
        }
        Ok(())
    }
}
