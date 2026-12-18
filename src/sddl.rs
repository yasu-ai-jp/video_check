//! Reads the access list of a Windows folder from its SDDL text and says whether anyone but you could read or change what is in it.
//! The text is plain, so this part is built (and tested) on every system; only `win_acl` (Windows) fetches the text.
//!
//! Map: problem (owner and rules -> a sentence or None) / sections / rule / mask_of / sid_of / TRUSTED, DANGEROUS
//!
//! Why: on Windows `normalize` keeps its work files in a folder directly under %LOCALAPPDATA%. That folder is yours alone only if its access list
//! says so, and `normalize` does not look at the output folder there, so the work folder itself is read here: when another user (or a group, or
//! everyone) is allowed to list or read it, to add or delete things in it or to change its rights or owner, the work is refused. Unclear text is refused too.

/// The SIDs that may hold any right: you (given), SYSTEM, Administrators, CREATOR OWNER (becomes the owner of what is made), OWNER RIGHTS
const TRUSTED: [&str; 4] = ["S-1-5-18", "S-1-5-32-544", "S-1-3-0", "S-1-3-4"];

/// Rights of a folder that let a user see what the work files are or change them: list / read data (0x1), add file (0x2), add subfolder (0x4),
/// delete child (0x40), DELETE (0x10000), change rights (0x40000), take ownership (0x80000), and the generic read / write / all bits.
/// Traversal, attributes, extended attributes and "read the rights" are not enough to harm.
const DANGEROUS: u32 = 0x1 | 0x2 | 0x4 | 0x40 | 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x8000_0000 | 0x4000_0000 | 0x1000_0000;

/// A sentence naming what makes the folder not yours alone, or None. `me` is your SID in text form (`S-1-5-21-...`). `with_inherit_only`: also count rules
/// that only apply to what is inside (set for the work folder, whose files they reach; not for the folder above it, where they do not reach the folder itself).
pub fn problem(sddl: &str, me: &str, with_inherit_only: bool) -> Option<String> {
    let secs = sections(sddl);
    let find = |c: char| secs.iter().find(|(k, _)| *k == c).map(|(_, v)| v.as_str());
    match find('O') {
        Some(o) => {
            let sid = sid_of(o.trim());
            if !trusted(&sid, me) {
                return Some(format!("the owner is another user ({sid})"));
            }
        }
        None => return Some("the owner is not known".to_string()),
    }
    let Some(d) = find('D') else { return Some("it has no access list (everyone may do everything)".to_string()) };
    let (flags, rules) = match d.find('(') {
        Some(i) => (&d[..i], &d[i..]),
        None => (d, ""),
    };
    if !flags.chars().all(|c| c.is_ascii_uppercase() || c == '_') {
        return Some(format!("its access list cannot be read (near '{}')", cut(flags)));
    }
    if flags.contains("NO_ACCESS_CONTROL") {
        return Some("it has no access list (everyone may do everything)".to_string());
    }
    let mut rest = rules.trim();
    while !rest.is_empty() {
        let Some(inner) = rest.strip_prefix('(') else { return Some(format!("its access list cannot be read (near '{}')", cut(rest))) };
        let Some(end) = inner.find(')') else { return Some("its access list cannot be read (a rule is not closed)".to_string()) };
        let (rule_text, after) = (&inner[..end], &inner[end + 1..]);
        match rule(rule_text, with_inherit_only) {
            Err(why) => return Some(why),
            Ok(Some((sid, mask))) if !trusted(&sid, me) && mask & DANGEROUS != 0 => {
                return Some(format!("a rule lets another user or group ({sid}) in (rights 0x{mask:x})"));
            }
            Ok(_) => {}
        }
        rest = after.trim_start();
    }
    None
}

fn cut(s: &str) -> String {
    s.chars().take(24).collect()
}

fn trusted(sid: &str, me: &str) -> bool {
    sid.eq_ignore_ascii_case(me) || TRUSTED.iter().any(|t| sid.eq_ignore_ascii_case(t))
}

/// "O:...G:...D:...S:..." -> (letter, text after the letter and colon); a letter inside parentheses is not a section
fn sections(s: &str) -> Vec<(char, String)> {
    let b: Vec<char> = s.chars().collect();
    let mut marks: Vec<(usize, char)> = Vec::new();
    let mut depth = 0i32;
    for (i, &c) in b.iter().enumerate() {
        match c {
            '(' => depth += 1,
            ')' => depth = (depth - 1).max(0),
            'O' | 'G' | 'D' | 'S' if depth == 0 && b.get(i + 1) == Some(&':') => marks.push((i, c)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for (n, &(i, c)) in marks.iter().enumerate() {
        let end = marks.get(n + 1).map_or(b.len(), |m| m.0);
        out.push((c, b[i + 2..end].iter().collect()));
    }
    out
}

/// One rule `type;flags;rights;object;inherited object;sid`: Ok(None) for a rule that takes rights away or does not apply here, Ok(Some((sid, mask))) for one that gives
fn rule(text: &str, with_inherit_only: bool) -> Result<Option<(String, u32)>, String> {
    let f: Vec<&str> = text.split(';').collect();
    if f.len() < 6 {
        return Err(format!("its access list cannot be read (rule '{}')", cut(text)));
    }
    match f[0] {
        "D" | "OD" | "XD" => return Ok(None),
        "A" | "OA" | "XA" | "ZA" => {}
        other => return Err(format!("its access list has a kind of rule that is not understood ('{}')", cut(other))),
    }
    let flags = f[1];
    if !with_inherit_only && flags.as_bytes().chunks(2).any(|c| c == b"IO") {
        return Ok(None);
    }
    let mask = mask_of(f[2]).ok_or_else(|| format!("its access list has rights that are not understood ('{}')", cut(f[2])))?;
    Ok(Some((sid_of(f[5].trim()), mask)))
}

/// rights: 0x hex, decimal, or two-letter names glued together (FA, FR, FW, FX, GA, GR, GW, GX, RC, SD, WD, WO); None when a name is not known
fn mask_of(t: &str) -> Option<u32> {
    let t = t.trim();
    if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return u32::from_str_radix(h, 16).ok();
    }
    if !t.is_empty() && t.bytes().all(|c| c.is_ascii_digit()) {
        return t.parse().ok();
    }
    if t.len() & 1 != 0 {
        return None;
    }
    let mut m = 0u32;
    for p in t.as_bytes().chunks(2) {
        m |= match p {
            b"FA" => 0x1f_01ff,
            b"FR" => 0x12_0089,
            b"FW" => 0x12_0116,
            b"FX" => 0x12_00a0,
            b"GA" => 0x1000_0000,
            b"GX" => 0x2000_0000,
            b"GW" => 0x4000_0000,
            b"GR" => 0x8000_0000,
            b"RC" => 0x2_0000,
            b"SD" => 0x1_0000,
            b"WD" => 0x4_0000,
            b"WO" => 0x8_0000,
            _ => return None,
        };
    }
    Some(m)
}

/// A SID in SDDL text: the short names that matter here become their S-1-... form; anything else (another short name, such as WD = everyone) is kept as it is and is not trusted
fn sid_of(t: &str) -> String {
    match t {
        "SY" => "S-1-5-18".into(),
        "BA" => "S-1-5-32-544".into(),
        "CO" => "S-1-3-0".into(),
        "OW" => "S-1-3-4".into(),
        other => other.to_string(),
    }
}
