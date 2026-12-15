#![forbid(unsafe_code)]
//! SigmaOS-update-notifier — pending-updates CLI.
//!
//! Commands:
//!   notifier check            — count + notify if changed since last run
//!   notifier check --dry-run  — count only, no notify/state write
//!   notifier list             — upgradable packages
//!   notifier notify [--force] — notify-send + mark state
//!   notifier backend          — detected package manager
//!
//! Inspired by update-notifier(1)/apt-listchanges: notifies once per
//! change in the upgradable set.

use std::process::ExitCode;

use update_notifier::{detect_manager, mark_notified, notify, should_notify, upgradable};

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-update-notifier: {msg}");
    ExitCode::FAILURE
}

const USAGE: &str = "usage: sigmaos-update-notifier <command>\n\
         \n\
         commands:\n\
         \x20 check [--dry-run]\n\
         \x20 list\n\
         \x20 notify [--force]\n\
         \x20 backend";

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

fn help() -> ! {
    println!("{USAGE}");
    std::process::exit(0);
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        help();
    }
    let Some((cmd, rest)) = args.split_first() else {
        usage();
    };
    match cmd.as_str() {
        "backend" => match detect_manager() {
            Some(m) => {
                println!("{}", m.as_str());
                ExitCode::SUCCESS
            }
            None => fail("no supported package manager detected"),
        },
        "list" => match upgradable() {
            Ok((mgr, pkgs)) => {
                println!("# backend: {} ({} upgradable)", mgr.as_str(), pkgs.len());
                for p in &pkgs {
                    println!(
                        "{:<40} {:<20} {} -> {}",
                        p.name, p.repo, p.current, p.candidate
                    );
                }
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        "check" => {
            let dry = rest.iter().any(|a| a == "--dry-run" || a == "-n");
            match upgradable() {
                Ok((mgr, pkgs)) => {
                    println!("{}: {} upgradable package(s)", mgr.as_str(), pkgs.len());
                    if pkgs.is_empty() {
                        return ExitCode::SUCCESS;
                    }
                    match should_notify(&pkgs, false) {
                        Ok(true) => {
                            if dry {
                                println!("would notify");
                                return ExitCode::SUCCESS;
                            }
                            let body = format!(
                                "{} package update(s) available. Run your package manager to upgrade.",
                                pkgs.len()
                            );
                            if let Err(e) = notify("SigmaOS Updates", &body) {
                                eprintln!("notify-send failed: {e}");
                            }
                            let _ = mark_notified(&pkgs);
                            println!("notified ({} update(s))", pkgs.len());
                            ExitCode::SUCCESS
                        }
                        Ok(false) => {
                            println!("no change since last notification");
                            ExitCode::SUCCESS
                        }
                        Err(e) => fail(e),
                    }
                }
                Err(e) => fail(e),
            }
        }
        "notify" => {
            let force = rest.iter().any(|a| a == "--force" || a == "-f");
            match upgradable() {
                Ok((mgr, pkgs)) => {
                    if pkgs.is_empty() {
                        println!("system is up to date");
                        return ExitCode::SUCCESS;
                    }
                    match should_notify(&pkgs, force) {
                        Ok(true) => {
                            let names: Vec<&str> =
                                pkgs.iter().take(5).map(|p| p.name.as_str()).collect();
                            let body = format!(
                                "{} update(s) via {}: {}{}",
                                pkgs.len(),
                                mgr.as_str(),
                                names.join(", "),
                                if pkgs.len() > 5 { ", ..." } else { "" }
                            );
                            if let Err(e) =
                                notify("SigmaOS Updates", &body).and_then(|_| mark_notified(&pkgs))
                            {
                                return fail(e);
                            }
                            println!("notified: {} update(s)", pkgs.len());
                            ExitCode::SUCCESS
                        }
                        Ok(false) => {
                            println!("already notified for this set (use --force)");
                            ExitCode::SUCCESS
                        }
                        Err(e) => fail(e),
                    }
                }
                Err(e) => fail(e),
            }
        }
        _ => usage(),
    }
}
