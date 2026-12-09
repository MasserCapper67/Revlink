//! Command-line parsing and Windows command-line quoting. Platform
//! independent so it can be tested on any host.

#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    /// DLLs loaded, in order, into every process before it starts running.
    pub hooks: Vec<String>,
    /// Helper processes, started first and killed when the main one exits.
    pub background: Vec<Vec<String>>,
    /// The process whose lifetime and exit code we adopt.
    pub foreground: Vec<String>,
}

pub const USAGE: &str = "usage: rl-inject -k <hook.dll> [-k <hook.dll>]... [-- bg <exe> [args...]]... -- fg <exe> [args...]";

pub fn parse(args: &[String]) -> Result<Plan, String> {
    let mut groups = args.split(|a| a == "--");
    let head = groups.next().unwrap_or_default();
    let mut hooks = Vec::new();
    for pair in head.chunks(2) {
        match pair {
            [flag, hook] if flag == "-k" => hooks.push(hook.clone()),
            _ => return Err("expected one or more -k <hook.dll> first".to_owned()),
        }
    }
    if hooks.is_empty() {
        return Err("expected one or more -k <hook.dll> first".to_owned());
    }
    let mut background = Vec::new();
    let mut foreground = None;
    for group in groups {
        match group {
            [kind, command @ ..] if kind == "bg" && !command.is_empty() => background.push(command.to_vec()),
            [kind, command @ ..] if kind == "fg" && !command.is_empty() => {
                if foreground.replace(command.to_vec()).is_some() {
                    return Err("only one fg process is allowed".to_owned());
                }
            }
            _ => return Err("each group must be `bg <exe> ...` or `fg <exe> ...`".to_owned()),
        }
    }
    let foreground = foreground.ok_or("an fg process is required")?;
    Ok(Plan { hooks, background, foreground })
}

/// Quotes one argument the way `CommandLineToArgvW` and the MSVC runtime
/// parse it back.
pub fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_owned();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                // Backslashes before a quote must be doubled, then the
                // quote itself escaped.
                out.extend(std::iter::repeat_n('\\', backslashes + 1));
                backslashes = 0;
            }
            _ => backslashes = 0,
        }
        out.push(c);
    }
    // Trailing backslashes would otherwise escape the closing quote.
    out.extend(std::iter::repeat_n('\\', backslashes));
    out.push('"');
    out
}

pub fn command_line(args: &[String]) -> String {
    args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_groups() {
        let plan = parse(&v(&["-k", "h.dll", "--", "bg", "d.exe", "-c", "a.json", "--", "fg", "g.exe", "-m"])).unwrap();
        assert_eq!(plan.hooks, ["h.dll"]);
        let two = parse(&v(&["-k", "a.dll", "-k", "b.dll", "--", "fg", "g.exe"])).unwrap();
        assert_eq!(two.hooks, ["a.dll", "b.dll"]);
        assert!(parse(&v(&["-k", "a.dll", "-k", "--", "fg", "g.exe"])).is_err());
        assert!(parse(&v(&["--", "fg", "g.exe"])).is_err());
        assert_eq!(plan.background, vec![v(&["d.exe", "-c", "a.json"])]);
        assert_eq!(plan.foreground, v(&["g.exe", "-m"]));
        assert!(parse(&v(&["-k", "h.dll"])).is_err());
        assert!(parse(&v(&["-k", "h.dll", "--", "fg"])).is_err());
        assert!(parse(&v(&["-k", "h.dll", "--", "fg", "a", "--", "fg", "b"])).is_err());
        assert!(parse(&v(&["g.exe"])).is_err());
    }

    #[test]
    fn quoting() {
        assert_eq!(quote("plain"), "plain");
        assert_eq!(quote(""), "\"\"");
        assert_eq!(quote("two words"), "\"two words\"");
        assert_eq!(quote(r"C:\dir with space\"), r#""C:\dir with space\\""#);
        assert_eq!(quote(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote(r#"a\"b"#), r#""a\\\"b""#);
        assert_eq!(command_line(&v(&["a.exe", "x y", "z"])), r#"a.exe "x y" z"#);
    }
}
