//! Estimate the resource cost of a batch call before submitting it (issue #919).
//!
//! Runs one batch call in a local Soroban test environment, then compares
//! what it used (CPU instructions, memory, ledger entries read and written,
//! bytes, events) with the per-transaction limits of Stellar Mainnet that
//! soroban-sdk ships. It can also search for the largest batch that fits.
//!
//! Run it through `scripts/estimate_batch_cost.sh`, or directly:
//!
//! ```text
//! cargo run -p asset-token --example batch_cost -- <operation> <size> [--wasm-dir DIR]
//! cargo run -p asset-token --example batch_cost -- <operation> --max [--wasm-dir DIR]
//! ```
//!
//! Operations:
//! - `allowlist`: `compliance::add_to_allowlist_batch` with `size` new entries.
//! - `mint`:      `asset_token::mint_batch` to `size` approved recipients.
//! - `transfer`:  `asset_token::transfer_batch` to `size` approved recipients.
//!
//! With `--wasm-dir`, the contracts are deployed from the release Wasm files
//! (`compliance.wasm`, `asset_token.wasm`) so VM instantiation and Wasm
//! execution are metered too. Without it, the contracts run as native Rust
//! and the CPU and memory figures are lower than on chain; the ledger-entry
//! and byte counts are the same either way.
//!
//! The figures are estimates: the host does not model transaction-size costs,
//! and the limits and fee rates are the ones bundled with this soroban-sdk
//! version, not the live network configuration.

use std::{env as std_env, fs, path::PathBuf, process::exit};

use asset_token::{AssetTokenContract, AssetTokenContractClient};
use compliance::{AllowlistEntry, ComplianceContract, ComplianceContractClient};
use soroban_sdk::{
    testutils::{
        cost_estimate::{CostEstimate, NetworkInvocationResourceLimits},
        Address as _, EnvTestConfig,
    },
    Address, Env, String, Vec,
};

/// Per-transaction limits the measured call is judged against.
struct Limits {
    instructions: i64,
    mem_bytes: i64,
    ledger_entries: u32,
    disk_read_entries: u32,
    write_entries: u32,
    disk_read_bytes: u32,
    write_bytes: u32,
    contract_events_size_bytes: u32,
}

impl Limits {
    /// The Stellar Mainnet limits bundled with this soroban-sdk version.
    fn mainnet() -> Limits {
        // soroban-sdk does not re-export the limits type, so name it through
        // the signature of `CostEstimate::enforce_resource_limits`.
        fn bundled<T: NetworkInvocationResourceLimits>(_: fn(&CostEstimate, T)) -> T {
            T::mainnet()
        }
        let l = bundled(CostEstimate::enforce_resource_limits);
        Limits {
            instructions: l.instructions,
            mem_bytes: l.mem_bytes,
            ledger_entries: l.ledger_entries,
            disk_read_entries: l.disk_read_entries,
            write_entries: l.write_entries,
            disk_read_bytes: l.disk_read_bytes,
            write_bytes: l.write_bytes,
            contract_events_size_bytes: l.contract_events_size_bytes,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Allowlist,
    Mint,
    Transfer,
}

impl Op {
    fn parse(s: &str) -> Option<Op> {
        match s {
            "allowlist" => Some(Op::Allowlist),
            "mint" => Some(Op::Mint),
            "transfer" => Some(Op::Transfer),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Op::Allowlist => "compliance.add_to_allowlist_batch",
            Op::Mint => "asset_token.mint_batch",
            Op::Transfer => "asset_token.transfer_batch",
        }
    }
}

/// What one measured call used.
struct Usage {
    instructions: i64,
    mem_bytes: i64,
    footprint_entries: u32,
    disk_read_entries: u32,
    write_entries: u32,
    read_bytes: u32,
    write_bytes: u32,
    events_bytes: u32,
    fee_stroops: i64,
}

/// One resource row: name, used, limit.
/// The footprint row is the host's own total: entries read from disk, live
/// entries accessed in memory, and entries written.
fn rows(u: &Usage, l: &Limits) -> [(&'static str, i64, i64); 8] {
    [
        ("cpu instructions", u.instructions, l.instructions),
        ("memory bytes", u.mem_bytes, l.mem_bytes),
        (
            "footprint entries",
            u.footprint_entries as i64,
            l.ledger_entries as i64,
        ),
        (
            "disk read entries",
            u.disk_read_entries as i64,
            l.disk_read_entries as i64,
        ),
        (
            "ledger entries written",
            u.write_entries as i64,
            l.write_entries as i64,
        ),
        ("bytes read", u.read_bytes as i64, l.disk_read_bytes as i64),
        ("bytes written", u.write_bytes as i64, l.write_bytes as i64),
        (
            "event bytes",
            u.events_bytes as i64,
            l.contract_events_size_bytes as i64,
        ),
    ]
}

fn fits(u: &Usage, l: &Limits) -> bool {
    rows(u, l).iter().all(|(_, used, limit)| used <= limit)
}

struct Wasm {
    compliance: std::vec::Vec<u8>,
    asset_token: std::vec::Vec<u8>,
}

fn load_wasm(dir: &PathBuf) -> Wasm {
    let read = |name: &str| {
        let path = dir.join(name);
        fs::read(&path).unwrap_or_else(|e| {
            eprintln!("cannot read {}: {e}", path.display());
            eprintln!("build it first: cargo build --release --target wasm32v1-none -p compliance -p asset-token");
            exit(2)
        })
    };
    Wasm {
        compliance: read("compliance.wasm"),
        asset_token: read("asset_token.wasm"),
    }
}

/// Set the environment up for `op` with `size` recipients, run the batch call
/// once, and return what it used, or `None` if the call failed.
fn measure(op: Op, size: u32, wasm: Option<&Wasm>) -> Option<Usage> {
    let env = Env::new_with_config(EnvTestConfig {
        capture_snapshot_at_drop: false,
    });
    env.mock_all_auths();
    // Setup can exceed per-call limits, and the measured call is judged
    // against the mainnet limits below rather than the test budget, so lift
    // both. The figures reported come from invocation metering, not the budget.
    env.cost_estimate().disable_resource_limits();
    env.cost_estimate().budget().reset_unlimited();

    let compliance_id = match wasm {
        Some(w) => env.register(w.compliance.as_slice(), ()),
        None => env.register(ComplianceContract, ()),
    };
    let compliance = ComplianceContractClient::new(&env, &compliance_id);
    let admin = Address::generate(&env);
    compliance.initialize(&admin);
    let us = String::from_str(&env, "US");

    let recipients: Vec<Address> = {
        let mut v = Vec::new(&env);
        for _ in 0..size {
            v.push_back(Address::generate(&env));
        }
        v
    };
    let entries = |who: &Vec<Address>| {
        let mut out = Vec::new(&env);
        for a in who.iter() {
            out.push_back(AllowlistEntry {
                address: a,
                jurisdiction: us.clone(),
                expires_at: 0,
            });
        }
        out
    };

    let result = if op == Op::Allowlist {
        compliance.add_to_allowlist(&admin, &admin, &us, &0);
        let batch = entries(&recipients);
        compliance.try_add_to_allowlist_batch(&admin, &batch).ok()
    } else {
        let mut everyone = recipients.clone();
        everyone.push_back(admin.clone());
        compliance.add_to_allowlist_batch(&admin, &entries(&everyone));

        let token_id = match wasm {
            Some(w) => env.register(w.asset_token.as_slice(), ()),
            None => env.register(AssetTokenContract, ()),
        };
        let token = AssetTokenContractClient::new(&env, &token_id);
        token.initialize(
            &admin,
            &String::from_str(&env, "Estimate"),
            &String::from_str(&env, "EST"),
            &String::from_str(&env, "real_estate"),
            &(size as i128 * 1_000 + 1_000_000),
            &0u32,
            &compliance_id,
            &String::from_str(&env, "batch cost estimate"),
            &1_000_000i128,
        );
        let mut pairs = Vec::new(&env);
        for a in recipients.iter() {
            pairs.push_back((a, 1_000i128));
        }
        if op == Op::Mint {
            token.try_mint_batch(&admin, &pairs).ok()
        } else {
            token.try_transfer_batch(&admin, &pairs).ok()
        }
    };
    match result {
        Some(Ok(())) => {}
        _ => return None,
    }

    let r = env.cost_estimate().resources();
    let fee = env.cost_estimate().fee();
    Some(Usage {
        instructions: r.instructions,
        mem_bytes: r.mem_bytes,
        footprint_entries: r.disk_read_entries + r.memory_read_entries + r.write_entries,
        disk_read_entries: r.disk_read_entries,
        write_entries: r.write_entries,
        read_bytes: r.disk_read_bytes,
        write_bytes: r.write_bytes,
        events_bytes: r.contract_events_size_bytes,
        fee_stroops: fee.total,
    })
}

fn report(op: Op, size: u32, u: &Usage, l: &Limits, native: bool) {
    println!("{} with {} entries", op.name(), size);
    println!(
        "  {:<24} {:>14} {:>14} {:>7}",
        "resource", "used", "mainnet limit", "of limit"
    );
    for (name, used, limit) in rows(u, l) {
        let pct = if limit > 0 { used * 100 / limit } else { 0 };
        let flag = if used > limit { "  OVER" } else { "" };
        println!("  {name:<24} {used:>14} {limit:>14} {pct:>6}%{flag}");
    }
    println!(
        "  estimated fee: {} stroops ({:.4} XLM)",
        u.fee_stroops,
        u.fee_stroops as f64 / 1e7
    );
    println!(
        "  verdict: {}",
        if fits(u, l) {
            "fits in one transaction"
        } else {
            "too large for one transaction; split the batch"
        }
    );
    if native {
        println!("  note: native run, so CPU and memory are below on-chain cost; use --wasm-dir (the script default) for those");
    }
}

/// Largest size in `1..=cap` whose call succeeds and fits, by bisection.
fn largest_fitting(op: Op, cap: u32, wasm: Option<&Wasm>, l: &Limits) -> Option<(u32, Usage)> {
    let ok = |n: u32| measure(op, n, wasm).filter(|u| fits(u, l));
    let mut best = ok(1).map(|u| (1, u))?;
    let (mut lo, mut hi) = (1u32, cap);
    while lo < hi {
        let mid = lo + (hi - lo + 1) / 2;
        match ok(mid) {
            Some(u) => {
                best = (mid, u);
                lo = mid;
            }
            None => hi = mid - 1,
        }
    }
    Some(best)
}

fn usage() -> ! {
    eprintln!(
        "usage: batch_cost <allowlist|mint|transfer> (<size>|--max) [--wasm-dir DIR] [--cap N]"
    );
    exit(2)
}

fn main() {
    let args: std::vec::Vec<std::string::String> = std_env::args().skip(1).collect();
    let op = args
        .first()
        .and_then(|s| Op::parse(s))
        .unwrap_or_else(|| usage());
    let mut size: Option<u32> = None;
    let mut find_max = false;
    let mut cap: u32 = 1_000;
    let mut wasm_dir: Option<PathBuf> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--max" => find_max = true,
            "--wasm-dir" => {
                i += 1;
                wasm_dir = Some(PathBuf::from(args.get(i).unwrap_or_else(|| usage())));
            }
            "--cap" => {
                i += 1;
                cap = args
                    .get(i)
                    .and_then(|s| s.parse().ok())
                    .unwrap_or_else(|| usage());
            }
            s => size = Some(s.parse().ok().filter(|n| *n > 0).unwrap_or_else(|| usage())),
        }
        i += 1;
    }
    let wasm = wasm_dir.as_ref().map(load_wasm);
    let limits = Limits::mainnet();

    if find_max {
        match largest_fitting(op, cap, wasm.as_ref(), &limits) {
            Some((n, u)) => {
                println!(
                    "largest {} batch that fits: {} (searched 1..={})",
                    op.name(),
                    n,
                    cap
                );
                report(op, n, &u, &limits, wasm.is_none());
            }
            None => {
                println!("even a batch of 1 does not fit or fails");
                exit(1);
            }
        }
        return;
    }

    let size = size.unwrap_or_else(|| usage());
    match measure(op, size, wasm.as_ref()) {
        Some(u) => {
            report(op, size, &u, &limits, wasm.is_none());
            if !fits(&u, &limits) {
                exit(1);
            }
        }
        None => {
            println!(
                "{} with {} entries failed in the local environment",
                op.name(),
                size
            );
            exit(1);
        }
    }
}
