//! The command line: options may stand anywhere, long options may be shortened to a unique prefix (`--tar`), `--target=-14` and `-oFILE` work,
//! and mistakes are reported the way Python's argparse did in the first version of this tool (usage + "video_check: error: ...", exit code 2).
//!
//! Map: Args / parse (-> Parsed::Run | Help | Error)

use crate::pyfmt::py_float;

pub const USAGE: &str = r#"usage: video_check [-h] [-o OUTPUT] [--target TARGET] [--tp TP] [--lra LRA]
                   [--standard {both,itu,wcag}] [--max-still MAX_STILL]
                   [--json] [--selftest]
                   [{check,loudness,normalize,flash,motion}] [files ...]"#;

pub const HELP: &str = r#"usage: video_check [-h] [-o OUTPUT] [--target TARGET] [--tp TP] [--lra LRA]
                   [--standard {both,itu,wcag}] [--max-still MAX_STILL]
                   [--json] [--selftest]
                   [{check,loudness,normalize,flash,motion}] [files ...]

Finishing checks for a rendered video: loudness, flashing light, still share

positional arguments:
  {check,loudness,normalize,flash,motion}
  files                 video files

options:
  -h, --help            show this help message and exit
  -o OUTPUT, --output OUTPUT
                        normalize: output file, .mp4 / .m4v / .mov / .m4a
                        (default <name>_normalized.<ext>; an existing file is
                        never overwritten)
  --target TARGET       target integrated loudness in LUFS (default -14)
  --tp TP               true-peak limit in dBTP (default -1.0)
  --lra LRA             normalize: loudness range target in LU (default 7)
  --standard {both,itu,wcag}
                        flash: which guideline's window to apply (default
                        both)
  --max-still MAX_STILL
                        motion: exit 1 when the nearly-still share is above
                        this percent (0-100)
  --json                print the values as JSON
  --selftest            run the built-in tests (synthetic video and audio)"#;

pub const COMMANDS: [&str; 5] = ["check", "loudness", "normalize", "flash", "motion"];
const STANDARDS: [&str; 3] = ["both", "itu", "wcag"];

#[derive(Clone, Debug)]
pub struct Args {
    pub command: Option<String>,
    pub files: Vec<String>,
    pub output: Option<String>,
    pub target: f64,
    pub tp: f64,
    pub lra: f64,
    pub standard: String,
    pub max_still: Option<f64>,
    pub json: bool,
    pub selftest: bool,
}

#[derive(Debug)]
pub enum Parsed {
    Run(Args),
    Help,
    Error(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Opt {
    Help,
    Output,
    Target,
    Tp,
    Lra,
    Standard,
    MaxStill,
    Json,
    Selftest,
}

const OPTIONS: [(&str, Opt); 11] = [
    ("-h", Opt::Help),
    ("--help", Opt::Help),
    ("-o", Opt::Output),
    ("--output", Opt::Output),
    ("--target", Opt::Target),
    ("--tp", Opt::Tp),
    ("--lra", Opt::Lra),
    ("--standard", Opt::Standard),
    ("--max-still", Opt::MaxStill),
    ("--json", Opt::Json),
    ("--selftest", Opt::Selftest),
];

fn display(o: Opt) -> &'static str {
    match o {
        Opt::Help => "-h/--help",
        Opt::Output => "-o/--output",
        Opt::Target => "--target",
        Opt::Tp => "--tp",
        Opt::Lra => "--lra",
        Opt::Standard => "--standard",
        Opt::MaxStill => "--max-still",
        Opt::Json => "--json",
        Opt::Selftest => "--selftest",
    }
}

fn takes_value(o: Opt) -> bool {
    !matches!(o, Opt::Help | Opt::Json | Opt::Selftest)
}

fn is_digit(c: char) -> bool {
    crate::pyfmt::ascii_digit(c).is_some_and(|d| d.is_ascii_digit())
}

fn is_negative_number(s: &str) -> bool {
    // ^-\d+$|^-\d*\.\d+$
    let Some(rest) = s.strip_prefix('-') else { return false };
    // digits of any script count, as Python's \d does
    if !rest.is_empty() && rest.chars().all(is_digit) {
        return true;
    }
    match rest.split_once('.') {
        Some((a, b)) => a.chars().all(is_digit) && !b.is_empty() && b.chars().all(is_digit),
        None => false,
    }
}

/// what a token that starts with '-' is
enum Kind {
    Positional,
    Option(Opt, Option<String>), // the option and its attached value (`--target=5`, `-ofile`)
    Unknown,
    Ambiguous(String),
}

fn classify(s: &str) -> Kind {
    if s.is_empty() || !s.starts_with('-') {
        return Kind::Positional;
    }
    if let Some((_, o)) = OPTIONS.iter().find(|(n, _)| *n == s) {
        return Kind::Option(*o, None);
    }
    if s.len() == 1 {
        return Kind::Positional;
    }
    if let Some((name, val)) = s.split_once('=') {
        if let Some((_, o)) = OPTIONS.iter().find(|(n, _)| *n == name) {
            return Kind::Option(*o, Some(val.to_string()));
        }
    }
    // a unique prefix of a long option, or a short option with its value stuck to it
    let mut found: Vec<(&str, Opt, Option<String>)> = Vec::new();
    if s.starts_with("--") {
        let (prefix, val) = match s.split_once('=') {
            Some((p, v)) => (p, Some(v.to_string())),
            None => (s, None),
        };
        for (n, o) in OPTIONS.iter() {
            if n.starts_with(prefix) {
                found.push((n, *o, val.clone()));
            }
        }
    } else if !s[1..].starts_with('-') {
        // `-` and one more character (a character, not a byte: the next one may be multi-byte)
        let cut = s.char_indices().nth(2).map_or(s.len(), |(i, _)| i);
        let short = &s[..cut];
        for (n, o) in OPTIONS.iter() {
            if *n == short {
                found.push((n, *o, Some(s[cut..].to_string())));
            } else if n.starts_with(s) {
                found.push((n, *o, None));
            }
        }
    }
    if found.len() > 1 {
        let names: Vec<&str> = found.iter().map(|f| f.0).collect();
        return Kind::Ambiguous(format!("ambiguous option: {} could match {}", shown_plain(s.split_once('=').map_or(s, |x| x.0)), names.join(", ")));
    }
    if let Some((_, o, v)) = found.into_iter().next() {
        return Kind::Option(o, v);
    }
    if is_negative_number(s) {
        return Kind::Positional;
    }
    if s.contains(' ') {
        return Kind::Positional;
    }
    Kind::Unknown
}

/// A user's word as it may be shown in an error message. A URL (it can carry a token or a signed query) is never shown: not as `scheme://...` at
/// the start, and not inside a mistyped option either (`--o=https://...`, `--ouptut=https://...`, `x=https://...`).
fn is_url_like(text: &str) -> bool {
    crate::media::looks_like_url(text) || text.contains("://")
}

const HIDDEN: &str = "(a URL: not shown, it can carry a secret)";

/// `repr(text)` for an error message, or a note that a URL is not shown
fn shown(text: &str) -> String {
    if is_url_like(text) {
        HIDDEN.to_string()
    } else {
        crate::motion::py_repr_str(text)
    }
}

/// the word as it is, or a note that a URL is not shown (for words that are listed without quotes)
fn shown_plain(text: &str) -> &str {
    if is_url_like(text) {
        HIDDEN
    } else {
        text
    }
}

fn percent(text: &str) -> Result<f64, String> {
    let Some(v) = py_float(text) else {
        return Err(format!("not a number: {}", shown(text)));
    };
    if !v.is_finite() || !(0.0..=100.0).contains(&v) {
        return Err(format!("must be a number from 0 to 100: {}", shown(text)));
    }
    Ok(v)
}

fn float_arg(name: &str, text: &str) -> Result<f64, String> {
    py_float(text).ok_or_else(|| format!("argument {name}: invalid float value: {}", shown(text)))
}

/// Parse the arguments (without the program name).
pub fn parse(argv: &[String]) -> Parsed {
    let mut a = Args {
        command: None,
        files: Vec::new(),
        output: None,
        target: -14.0,
        tp: -1.0,
        lra: 7.0,
        standard: "both".into(),
        max_still: None,
        json: false,
        selftest: false,
    };
    // what is left once the known options are taken out, in order: (text, is an unknown option)
    let mut rest: Vec<(String, bool)> = Vec::new();
    let mut i = 0;
    while i < argv.len() {
        let tok = &argv[i];
        i += 1;
        if tok == "--" {
            rest.extend(argv[i..].iter().map(|t| (t.clone(), false)));
            break;
        }
        match classify(tok) {
            Kind::Positional => rest.push((tok.clone(), false)),
            Kind::Unknown => rest.push((tok.clone(), true)),
            Kind::Ambiguous(m) => return Parsed::Error(m),
            Kind::Option(o, attached) => {
                if !takes_value(o) {
                    if let Some(v) = attached {
                        // `-hx` / `--json=1`
                        if o != Opt::Help || !v.is_empty() {
                            return Parsed::Error(format!("argument {}: ignored explicit argument {}", display(o), shown(&v)));
                        }
                    }
                    match o {
                        Opt::Help => return Parsed::Help,
                        Opt::Json => a.json = true,
                        _ => a.selftest = true,
                    }
                    continue;
                }
                let val = match attached {
                    Some(v) => v,
                    None => {
                        // the next token is the value unless it looks like another option
                        match argv.get(i) {
                            Some(n) if n != "--" && matches!(classify(n), Kind::Positional) => {
                                i += 1;
                                n.clone()
                            }
                            _ => return Parsed::Error(format!("argument {}: expected one argument", display(o))),
                        }
                    }
                };
                match o {
                    Opt::Output => a.output = Some(val),
                    Opt::Target => match float_arg("--target", &val) {
                        Ok(v) => a.target = v,
                        Err(e) => return Parsed::Error(e),
                    },
                    Opt::Tp => match float_arg("--tp", &val) {
                        Ok(v) => a.tp = v,
                        Err(e) => return Parsed::Error(e),
                    },
                    Opt::Lra => match float_arg("--lra", &val) {
                        Ok(v) => a.lra = v,
                        Err(e) => return Parsed::Error(e),
                    },
                    Opt::Standard => {
                        if !STANDARDS.contains(&val.as_str()) {
                            return Parsed::Error(format!(
                                "argument --standard: invalid choice: {} (choose from 'both', 'itu', 'wcag')",
                                shown(&val)
                            ));
                        }
                        a.standard = val;
                    }
                    Opt::MaxStill => match percent(&val) {
                        Ok(v) => a.max_still = Some(v),
                        Err(e) => return Parsed::Error(format!("argument --max-still: {e}")),
                    },
                    _ => {}
                }
            }
        }
    }
    // argparse gives the command and the files to the first run of plain words (even an empty one); every word after an
    // unknown option is then left over and reported as "unrecognized"
    let chunk = rest.iter().take_while(|(_, unk)| !*unk).count();
    if chunk > 0 {
        let c = &rest[0].0;
        if !COMMANDS.contains(&c.as_str()) {
            return Parsed::Error(format!(
                "argument command: invalid choice: {} (choose from 'check', 'loudness', 'normalize', 'flash', 'motion')",
                shown(c)
            ));
        }
        a.command = Some(c.clone());
        a.files = rest[1..chunk].iter().map(|x| x.0.clone()).collect();
    }
    if rest.len() > chunk {
        let left: Vec<&str> = rest[chunk..].iter().map(|x| shown_plain(&x.0)).collect();
        return Parsed::Error(format!("unrecognized arguments: {}", left.join(" ")));
    }
    Parsed::Run(a)
}
