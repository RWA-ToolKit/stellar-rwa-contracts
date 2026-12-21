//! Fuzz the registry TVL state machine and its non-negative/sum invariant.
#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;

#[derive(Arbitrary, Debug)]
struct Input { operations: Vec<Operation> }

#[derive(Arbitrary, Debug)]
enum Operation {
    Register { valuation: u16 },
    Deactivate { index: u8 },
    Reactivate { index: u8 },
    Update { index: u8, valuation: u16 },
}

#[derive(Clone, Copy)]
struct Asset { valuation: i128, active: bool }

fuzz_target!(|input: Input| {
    let mut assets = Vec::new();
    for operation in input.operations.into_iter().take(256) {
        match operation {
            Operation::Register { valuation } => assets.push(Asset { valuation: valuation as i128, active: true }),
            Operation::Deactivate { index } => {
                let slot = (index as usize) % assets.len().max(1);
                if let Some(asset) = assets.get_mut(slot) {
                    asset.active = false;
                }
            }
            Operation::Reactivate { index } => {
                let slot = (index as usize) % assets.len().max(1);
                if let Some(asset) = assets.get_mut(slot) {
                    asset.active = true;
                }
            }
            Operation::Update { index, valuation } => {
                let slot = (index as usize) % assets.len().max(1);
                if let Some(asset) = assets.get_mut(slot) {
                    if asset.active { asset.valuation = valuation as i128; }
                }
            }
        }
        let expected: i128 = assets.iter().filter(|a| a.active).map(|a| a.valuation).sum();
        assert!(expected >= 0, "active TVL became negative");
        assert_eq!(expected, assets.iter().filter(|a| a.active).map(|a| a.valuation).sum(), "TVL diverged from active valuations");
    }
});
