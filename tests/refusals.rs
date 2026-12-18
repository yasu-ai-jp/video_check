//! Refusals and clean-up found in review 11: the Windows access list (read from SDDL text, on every system), the retries of the interrupt
//! clean-up, and a URL that is never printed back.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::Command;
use video_check::proc::{clean_up_with, retrying};
use video_check::sddl::problem;

fn run(args: &[&str]) -> (i32, String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_video_check")).args(args).output().expect("run");
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

const ME: &str = "S-1-5-21-1-2-3-1001";

/// what Windows gives a folder under your own profile: SYSTEM, Administrators and you
fn own() -> String {
    format!("O:{ME}G:S-1-5-21-1-2-3-513D:PAI(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)(A;OICIID;FA;;;{ME})")
}

#[test]
fn a_windows_folder_of_your_own_is_accepted() {
    assert_eq!(problem(&own(), ME, true), None);
    assert_eq!(problem(&own(), ME, false), None);
    // owned by Administrators (a process that runs as an administrator makes its folders that way)
    assert_eq!(problem("O:BAG:BAD:PAI(A;OICIID;FA;;;SY)(A;OICIID;FA;;;BA)", ME, true), None);
    // the SID is compared without regard to case
    assert_eq!(problem(&own(), &ME.to_lowercase(), true), None);
}

#[test]
fn another_user_a_group_or_everyone_who_can_read_or_change_is_refused() {
    for (rule, why) in [
        ("(A;OICIID;0x1200a9;;;BU)", "Users can list and read"),
        ("(A;OICI;FR;;;AU)", "Authenticated Users can read"),
        ("(A;;FA;;;WD)", "Everyone has full control"),
        ("(A;OICI;GR;;;S-1-5-21-9-9-9-1002)", "another user, generic read"),
        ("(A;;0x2;;;BU)", "add file"),
        ("(A;;0x40;;;BU)", "delete child"),
        ("(A;;SD;;;BU)", "delete"),
        ("(A;;WDWO;;;BU)", "change rights and owner"),
        ("(XA;;FR;;;BU;(@User.x==1))", "a conditional allow rule"),
    ] {
        let t = format!("{}{rule}", own());
        assert!(problem(&t, ME, true).is_some(), "{why}: {t}");
    }
}

#[test]
fn rules_that_do_no_harm_are_not_a_problem() {
    // another user may only walk through the folder (traverse, read attributes, synchronize), nothing more
    assert_eq!(problem(&format!("{}(A;;FX;;;BU)(A;;0x100080;;;WD)", own()), ME, true), None);
    // a rule that takes rights away
    assert_eq!(problem(&format!("{}(D;;FA;;;WD)", own()), ME, true), None);
    // CREATOR OWNER and OWNER RIGHTS are the owner's own
    assert_eq!(problem(&format!("{}(A;OICIIO;FA;;;CO)(A;;FA;;;OW)", own()), ME, true), None);
}

#[test]
fn a_rule_that_only_reaches_what_is_inside_counts_for_the_work_folder_only() {
    let t = format!("{}(A;OICIIO;FR;;;BU)", own());
    assert_eq!(problem(&t, ME, false), None, "it does not reach the folder above itself");
    assert!(problem(&t, ME, true).is_some(), "it reaches the files inside the work folder");
}

#[test]
fn a_foreign_owner_a_missing_list_or_text_that_is_not_understood_is_refused() {
    for t in [
        "O:S-1-5-21-9-9-9-1002G:BAD:PAI(A;;FA;;;SY)",
        "O:BAG:BAD:NO_ACCESS_CONTROL",
        "O:BAG:BA",
        "G:BAD:PAI(A;;FA;;;SY)",
        "O:BAG:BAD:PAI(A;;FA;;;SY",
        "O:BAG:BAD:PAI(A;;FA)",
        "O:BAG:BAD:PAI(A;;QQ;;;SY)",
        "O:BAG:BAD:PAI(ZZ;;FA;;;SY)",
        "O:BAG:BAD:PAI garbage",
        "",
    ] {
        assert!(problem(t, ME, true).is_some(), "{t:?}");
    }
    // an empty list is a list that lets nobody in
    assert_eq!(problem("O:BAG:BAD:P", ME, true), None);
}

#[test]
fn the_retry_helper_tries_again_and_a_missing_thing_counts_as_removed() {
    let n = Cell::new(0);
    let r = retrying(|| {
        n.set(n.get() + 1);
        if n.get() < 3 { Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)) } else { Ok(()) }
    });
    assert!(r.is_ok());
    assert_eq!(n.get(), 3);
    let n = Cell::new(0);
    assert!(retrying(|| {
        n.set(n.get() + 1);
        Err(std::io::Error::from(std::io::ErrorKind::NotFound))
    })
    .is_ok());
    assert_eq!(n.get(), 1, "a thing that is not there is not tried again");
}

/// the clean-up after Ctrl-C: a file that cannot be removed at the first try (another program holds it) is tried again; one that stays is named
#[test]
fn the_interrupt_clean_up_retries_and_names_what_stays() {
    let files = [PathBuf::from("/x/busy_then_free"), PathBuf::from("/x/stuck")];
    let dirs = [PathBuf::from("/x/dir_busy_then_free"), PathBuf::from("/x/dir_stuck")];
    let calls: Cell<usize> = Cell::new(0);
    let busy_twice = |p: &Path, name: &str| -> std::io::Result<()> {
        if p.ends_with(name) {
            calls.set(calls.get() + 1);
            if calls.get() < 3 {
                return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
            }
        }
        Ok(())
    };
    let left = clean_up_with(
        &files[..1],
        &dirs[..1],
        &|p| busy_twice(p, "busy_then_free"),
        &|_| Ok(()),
    );
    assert!(left.is_empty(), "{left:?}");
    assert_eq!(calls.get(), 3, "removed at the third try");
    let left = clean_up_with(
        &files,
        &dirs,
        &|p| if p.ends_with("stuck") { Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)) } else { Ok(()) },
        &|p| if p.ends_with("dir_stuck") { Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied)) } else { Ok(()) },
    );
    assert_eq!(left.len(), 2, "{left:?}");
    assert!(left[0].contains("/x/stuck") && left[0].contains("remove it by hand"), "{left:?}");
    assert!(left[1].contains("/x/dir_stuck"), "{left:?}");
}

const SECRET: &str = "SECRETTOKEN123";

/// a URL (it can carry a token) is refused with exit code 2 and is not printed back anywhere: not in the text, not in the JSON
#[test]
fn a_url_is_refused_and_never_printed_back() {
    let url = format!("https://example.com/v.mp4?token={SECRET}");
    let cases: Vec<Vec<&str>> = vec![
        vec!["check", "--json", &url],
        vec!["check", &url],
        vec!["loudness", "--json", &url],
        vec!["flash", &url],
        vec!["motion", &url],
        vec!["normalize", &url],
        vec!["normalize", "in.mp4", "-o", &url],
        vec!["normalize", "--json", "in.mp4", "-o", &url],
    ];
    for args in cases {
        let (rc, out, err) = run(&args);
        assert_eq!(rc, 2, "{args:?}: {out}{err}");
        assert!(!out.contains(SECRET) && !err.contains(SECRET) && !out.contains("example.com") && !err.contains("example.com"), "{args:?}: {out}{err}");
        assert!(err.contains("looks like a URL") || err.contains("was not found"), "{args:?}: {err}");
    }
    // the sentence tells what to give instead
    let (_, _, err) = run(&["check", &url]);
    assert!(err.contains("file on this computer"), "{err}");
}

/// a mistake in the command line (a mistyped option, a wrong value, an extra word) must not print a URL back either: usage errors go to stderr too
#[test]
fn a_url_in_a_mistyped_command_line_is_never_printed_back() {
    let url = format!("https://example.com/v.mp4?token={SECRET}");
    let glued = |p: &str| format!("{p}{url}");
    let (o1, o2, o3, o4, o5) = (glued("--ouptut="), glued("--o="), glued("--zzz="), glued("-x"), glued("--"));
    let (t1, t2, t3) = (glued("--target="), glued("--max-still="), glued("--standard="));
    let (j1, h1, a1, a2) = (glued("--json="), glued("-hx"), glued("--t"), glued("--m"));
    let cases: Vec<Vec<&str>> = vec![
        // a mistyped option, the URL as its own word or glued on
        vec!["normalize", "in.mp4", "--ouptut", &url],
        vec!["normalize", "in.mp4", &o1],
        vec!["normalize", "in.mp4", &o3],
        vec!["normalize", "in.mp4", &o4],
        vec!["normalize", "in.mp4", &o5],
        vec![&o1, "normalize", "in.mp4"],
        vec!["--zzz", &url, "check", "a.mp4"],
        // a short option that is not one, and an ambiguous prefix
        vec!["check", "-q", &url],
        vec!["check", &a1, "a.mp4"],
        vec!["check", &a2, "a.mp4"],
        // a wrong value
        vec!["check", &t1, "a.mp4"],
        vec!["check", "--target", &url, "a.mp4"],
        vec!["check", "--tp", &url, "a.mp4"],
        vec!["check", "--lra", &url, "a.mp4"],
        vec!["motion", &t2, "a.mp4"],
        vec!["motion", "--max-still", &url, "a.mp4"],
        vec!["flash", &t3, "a.mp4"],
        vec!["flash", "--standard", &url, "a.mp4"],
        // an option that takes no value
        vec!["check", &j1, "a.mp4"],
        vec!["check", &h1],
        // a word that is not a command, and an extra word after an unknown option
        vec![&url, "a.mp4"],
        vec![&o2, "a.mp4"],
        vec!["check", "a.mp4", "--nope", &url],
        vec!["check", "--nope", "a.mp4", &url, &url],
    ];
    for args in cases {
        let (rc, out, err) = run(&args);
        assert_eq!(rc, 2, "{args:?}: {out}{err}");
        for gone in [SECRET, "example.com", "v.mp4"] {
            assert!(!out.contains(gone) && !err.contains(gone), "{args:?}: {gone} was printed: {out}{err}");
        }
    }
    // the mistake itself is still named when no URL is in it
    let (_, _, err) = run(&["normalize", "in.mp4", "--ouptut", "x.mp4"]);
    assert!(err.contains("unrecognized arguments: --ouptut x.mp4"), "{err}");
    let (_, _, err) = run(&["check", "--target", "abc", "a.mp4"]);
    assert!(err.contains("invalid float value: 'abc'"), "{err}");
    // and a mistyped option with a URL says that a URL was held back
    let (_, _, err) = run(&["normalize", "in.mp4", "--ouptut", &url]);
    assert!(err.contains("not shown"), "{err}");
}

#[test]
fn only_an_address_with_a_scheme_counts_as_a_url() {
    use video_check::media::looks_like_url;
    assert!(looks_like_url("https://a/b") && looks_like_url("udp://1.2.3.4:5") && looks_like_url("s3+x://b"));
    assert!(!looks_like_url("./https://a") && !looks_like_url("a.mp4") && !looks_like_url("C:\\v\\a.mp4") && !looks_like_url("file:a.mp4"));
}
