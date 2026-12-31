#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteAction {
    PlayPause,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliMode {
    LaunchGui,
    RemoteCommand(RemoteAction),
    InvalidArgs,
}

fn parse_action(raw: &str) -> Option<RemoteAction> {
    let normalized = raw
        .trim()
        .trim_start_matches(|c| c == '-' || c == '/')
        .to_ascii_lowercase();
    match normalized.as_str() {
        "play/pause" | "play-pause" | "playpause" | "toggle" => Some(RemoteAction::PlayPause),
        _ => None,
    }
}

pub fn parse_cli_args<I, S>(args: I) -> CliMode
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let non_empty: Vec<String> = args
        .into_iter()
        .map(|s| s.as_ref().trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    match non_empty.len() {
        0 => CliMode::LaunchGui,
        1 => {
            let arg = &non_empty[0];
            let lower = arg.to_ascii_lowercase();
            let candidate = if let Some(rest) = lower.strip_prefix("--cmd=") {
                rest
            } else {
                arg.as_str()
            };
            parse_action(candidate)
                .map(CliMode::RemoteCommand)
                .unwrap_or(CliMode::InvalidArgs)
        }
        2 => {
            if non_empty[0].eq_ignore_ascii_case("--cmd") {
                parse_action(&non_empty[1])
                    .map(CliMode::RemoteCommand)
                    .unwrap_or(CliMode::InvalidArgs)
            } else {
                CliMode::InvalidArgs
            }
        }
        _ => CliMode::InvalidArgs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_whitespace_args_launch_gui() {
        assert_eq!(parse_cli_args([] as [&str; 0]), CliMode::LaunchGui);
        assert_eq!(parse_cli_args(["", "   ", "\t"]), CliMode::LaunchGui);
    }

    #[test]
    fn accepted_play_pause_aliases() {
        let singles = [
            "-Play/pause",
            "/playpause",
            "-play-pause",
            "-toggle",
            "Play/pause",
            "TOGGLE",
            "--cmd=play/pause",
            "--cmd=TOGGLE",
            "--CMD=-play/pause",
            "--cmd=/playpause",
        ];
        for arg in singles {
            assert_eq!(
                parse_cli_args([arg]),
                CliMode::RemoteCommand(RemoteAction::PlayPause),
                "failed for {arg}"
            );
        }

        let pairs = [
            ["--cmd", "play/pause"],
            ["--CMD", "-play/pause"],
            ["--cmd", "toggle"],
            ["--cmd", "playpause"],
        ];
        for pair in pairs {
            assert_eq!(
                parse_cli_args(pair),
                CliMode::RemoteCommand(RemoteAction::PlayPause),
                "failed for {:?}",
                pair
            );
        }
    }

    #[test]
    fn unknown_and_extra_args_are_invalid() {
        let invalids: &[&[&str]] = &[
            &["--foo"],
            &["unknown"],
            &["--cmd"],
            &["--cmd", "foo"],
            &["--cmd="],
            &["-Play/pause", "--extra"],
            &["--cmd", "play/pause", "extra"],
        ];
        for args in invalids {
            assert_eq!(
                parse_cli_args(args.iter().copied()),
                CliMode::InvalidArgs,
                "expected invalid for {:?}",
                args
            );
        }
    }
}
