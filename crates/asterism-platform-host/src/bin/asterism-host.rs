//! `asterism-host --config <path> [--echo] [--control] [--pcap <file>] [--sim-clock]`:
//! runs an Asterism node on UDP.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use asterism_platform_host::{Host, HostConfig, HostOptions};

const USAGE: &str =
    "usage: asterism-host --config <path> [--echo] [--control] [--pcap <file>] [--sim-clock]

  --config <path>  TOML configuration (see example.toml)
  --echo           add a test echo leg: a client hears itself 1 s after it unkeys
  --control        read commands on stdin (connect <node> [transceive|monitor],
                   disconnect <node>, disconnect-all, status, quit); replies on stdout
  --pcap <file>    record every datagram sent and received
  --sim-clock      tests only: the clock moves only on the control command
                   `advance <ms>` (needs --control); for the simulated radio";

fn main() -> ExitCode {
    let mut config: Option<PathBuf> = None;
    let mut echo = false;
    let mut control = false;
    let mut pcap: Option<PathBuf> = None;
    let mut sim_clock = false;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" => config = args.next().map(PathBuf::from),
            "--echo" => echo = true,
            "--control" => control = true,
            "--pcap" => pcap = args.next().map(PathBuf::from),
            "--sim-clock" => sim_clock = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("asterism-host: unknown argument {other:?}\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(path) = config else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let cfg = match HostConfig::load(&path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("asterism-host: {e}");
            return ExitCode::from(2);
        }
    };
    if sim_clock && !control {
        eprintln!("asterism-host: --sim-clock needs --control (nothing could move the clock)");
        return ExitCode::from(2);
    }
    let opts = HostOptions {
        echo,
        log: true,
        control,
        sim_clock,
    };
    let mut host = match Host::new(&cfg, opts) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("asterism-host: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Some(p) = &pcap {
        if let Err(e) = host.set_pcap(p) {
            eprintln!("asterism-host: {}: {e}", p.display());
            return ExitCode::FAILURE;
        }
    }
    let stop = AtomicBool::new(false);
    match host.run(&stop) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("asterism-host: {e}");
            ExitCode::FAILURE
        }
    }
}
