#[derive(Debug)]
pub struct Req {
    pub command: String,
    pub id: Option<String>,
    pub json: bool,
    pub output_file: Option<String>,
}

#[derive(Debug)]
pub enum Invocation {
    Open,
    List,
    Help,
    Request(Req),
    /// `runbox --attach [ID]`: answer a waiting request from this terminal.
    Attach(Option<String>),
    /// The window process's side of --attach. Not in the usage text: only
    /// `runbox --attach` sends these.
    AttachList,
    AttachClaim {
        id: String,
        pid: u32,
    },
    AttachDone {
        id: String,
        outcome: AttachOutcome,
    },
    Bad(String),
}

/// How an attached request ended. `path` is a file holding the run's cleaned
/// output; the window process reads it and removes it.
#[derive(Debug, PartialEq, Eq)]
pub enum AttachOutcome {
    Ran { code: u8, path: String },
    Killed { code: u8, path: String },
    Declined,
}

fn valid_id(name: &str) -> bool {
    let b = name.as_bytes();
    (1..=32).contains(&b.len())
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'.' || *c == b'_' || *c == b'-')
}

pub fn parse(args: &[String]) -> Invocation {
    if args.is_empty() {
        return Invocation::Open;
    }
    if args.len() == 1 {
        match args[0].as_str() {
            "--help" | "-h" => return Invocation::Help,
            "--list" => return Invocation::List,
            "--attach" => return Invocation::Attach(None),
            "--attach-list" => return Invocation::AttachList,
            _ => {}
        }
    }
    if let Some(attach) = parse_attach(args) {
        return attach;
    }

    let mut command: Option<String> = None;
    let mut id: Option<String> = None;
    let mut json = false;
    let mut output_file: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--request" => {
                if command.is_some() || i + 1 >= args.len() {
                    return Invocation::Bad(args.join(" "));
                }
                let cmd = args[i + 1].clone();
                if cmd.trim().is_empty() {
                    return Invocation::Bad(args.join(" "));
                }
                command = Some(cmd);
                i += 2;
            }
            "--id" => {
                if id.is_some() || i + 1 >= args.len() {
                    return Invocation::Bad(args.join(" "));
                }
                let name = args[i + 1].clone();
                if !valid_id(&name) {
                    return Invocation::Bad(args.join(" "));
                }
                id = Some(name);
                i += 2;
            }
            "--json" => {
                if json {
                    return Invocation::Bad(args.join(" "));
                }
                json = true;
                i += 1;
            }
            "--output-file" => {
                if output_file.is_some() || i + 1 >= args.len() {
                    return Invocation::Bad(args.join(" "));
                }
                output_file = Some(args[i + 1].clone());
                i += 2;
            }
            _ => return Invocation::Bad(args.join(" ")),
        }
    }

    match command {
        Some(cmd) => Invocation::Request(Req {
            command: cmd,
            id,
            json,
            output_file,
        }),
        None => Invocation::Bad(args.join(" ")),
    }
}

/// The `--attach ID` and hidden `--attach-*` forms, or None when `args` isn't one.
fn parse_attach(args: &[String]) -> Option<Invocation> {
    let bad = || Some(Invocation::Bad(args.join(" ")));
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        ["--attach", id] => {
            if valid_id(id) {
                Some(Invocation::Attach(Some(id.to_string())))
            } else {
                bad()
            }
        }
        ["--attach-claim", id, pid] => match pid.parse::<u32>() {
            Ok(pid) if valid_id(id) && pid > 0 => Some(Invocation::AttachClaim {
                id: id.to_string(),
                pid,
            }),
            _ => bad(),
        },
        ["--attach-done", id, "declined"] if valid_id(id) => Some(Invocation::AttachDone {
            id: id.to_string(),
            outcome: AttachOutcome::Declined,
        }),
        ["--attach-done", id, kind @ ("ran" | "killed"), code, path] if valid_id(id) => {
            let Ok(code) = code.parse::<u8>() else {
                return bad();
            };
            let path = path.to_string();
            let outcome = if *kind == "ran" {
                AttachOutcome::Ran { code, path }
            } else {
                AttachOutcome::Killed { code, path }
            };
            Some(Invocation::AttachDone {
                id: id.to_string(),
                outcome,
            })
        }
        [first, ..] if first.starts_with("--attach") => bad(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn normal_full() {
        match parse(&a(&[
            "--request",
            "ls",
            "--id",
            "mac-wipe",
            "--json",
            "--output-file",
            "/tmp/o.txt",
        ])) {
            Invocation::Request(r) => {
                assert_eq!(r.command, "ls");
                assert_eq!(r.id, Some("mac-wipe".to_string()));
                assert!(r.json);
                assert_eq!(r.output_file, Some("/tmp/o.txt".to_string()));
            }
            o => panic!("expected Request, got {:?}", o),
        }
    }

    #[test]
    fn normal_json_first() {
        match parse(&a(&["--json", "--request", "ls"])) {
            Invocation::Request(r) => {
                assert_eq!(r.command, "ls");
                assert_eq!(r.id, None);
                assert!(r.json);
                assert_eq!(r.output_file, None);
            }
            o => panic!("expected Request, got {:?}", o),
        }
    }

    #[test]
    fn edge_32_id_ok() {
        let id = "a".repeat(32);
        match parse(&a(&["--request", "ls", "--id", &id])) {
            Invocation::Request(r) => assert_eq!(r.id, Some(id)),
            o => panic!("expected Request, got {:?}", o),
        }
    }

    #[test]
    fn edge_33_id_bad() {
        assert!(matches!(
            parse(&a(&["--request", "ls", "--id", &"a".repeat(33)])),
            Invocation::Bad(_)
        ));
    }

    #[test]
    fn edge_id_space_bad() {
        assert!(matches!(
            parse(&a(&["--request", "ls", "--id", "a b"])),
            Invocation::Bad(_)
        ));
    }

    #[test]
    fn neg_json_twice() {
        assert!(matches!(
            parse(&a(&["--request", "ls", "--json", "--json"])),
            Invocation::Bad(_)
        ));
    }

    #[test]
    fn neg_id_missing_value() {
        assert!(matches!(
            parse(&a(&["--request", "ls", "--id"])),
            Invocation::Bad(_)
        ));
    }

    #[test]
    fn neg_json_only() {
        assert!(matches!(parse(&a(&["--json"])), Invocation::Bad(_)));
    }

    #[test]
    fn neg_list_mixed() {
        assert!(matches!(parse(&a(&["--list", "x"])), Invocation::Bad(_)));
    }

    #[test]
    fn neg_bogus() {
        assert!(matches!(parse(&a(&["--bogus"])), Invocation::Bad(_)));
    }

    #[test]
    fn neg_ws_command() {
        assert!(matches!(
            parse(&a(&["--request", "  "])),
            Invocation::Bad(_)
        ));
    }

    #[test]
    fn open_help_list() {
        assert!(matches!(parse(&a(&[])), Invocation::Open));
        assert!(matches!(parse(&a(&["--help"])), Invocation::Help));
        assert!(matches!(parse(&a(&["-h"])), Invocation::Help));
        assert!(matches!(parse(&a(&["--list"])), Invocation::List));
    }
}
