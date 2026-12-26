//! Shared synthetic workload. No data from the checkout or scheduler prompt.
use hocket_core::{HocketError, Result};
use serde::Deserialize;

pub const A1: &str = r"printf '[3,1,4,1,5]\n'";
pub const A2: &str = "awk '{print $1 * 2}' sum.txt";
pub const INPUT: [u8; 5] = [3, 1, 4, 1, 5];

pub fn sample(stdout: &str) -> Result<[u8; 5]> {
    serde_json::from_str(stdout)
        .ok()
        .filter(|input: &[u8; 5]| *input == INPUT)
        .ok_or_else(|| HocketError::Llm("invalid synthetic input".into()))
}

pub fn checked_sum(content: &str, input: &[u8; 5]) -> Result<String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Answer {
        sum: u8,
    }
    let invalid = || HocketError::Llm("invalid model answer".into());
    if content.len() > 64 {
        return Err(invalid());
    }
    let answer: Answer = serde_json::from_str(content).map_err(|_| invalid())?;
    if answer.sum != input.iter().sum::<u8>() {
        return Err(invalid());
    }
    Ok(format!("{}\n", answer.sum))
}
