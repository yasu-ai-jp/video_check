//! The text and numbers the tool prints: Python-compatible number formats, JSON layout, argument errors.

use video_check::args::{parse, Parsed};
use video_check::pyfmt::{clean, dumps, float_repr, fmt_f, fmt_g, py_float, round_n, Json};

fn argv(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn float_repr_matches_python() {
    let cases = [
        (1.0, "1.0"),
        (0.5, "0.5"),
        (-14.0, "-14.0"),
        (5.73881e-05, "5.73881e-05"),
        (1e16, "1e+16"),
        (1.5e300, "1.5e+300"),
        (0.0001, "0.0001"),
        (0.00001, "1e-05"),
        (123456789.125, "123456789.125"),
        (0.1 + 0.2, "0.30000000000000004"),
        (-0.0, "-0.0"),
    ];
    for (x, want) in cases {
        assert_eq!(float_repr(x), want);
    }
    assert_eq!(float_repr(f64::NEG_INFINITY), "-inf");
    assert_eq!(float_repr(f64::NAN), "nan");
}

#[test]
fn g_and_f_formats() {
    assert_eq!(fmt_g(-14.0), "-14");
    assert_eq!(fmt_g(7.0), "7");
    assert_eq!(fmt_g(0.5), "0.5");
    assert_eq!(fmt_g(-1.0), "-1");
    assert_eq!(fmt_g(1e-5), "1e-05");
    assert_eq!(fmt_g(1234567.0), "1.23457e+06");
    assert_eq!(fmt_f(-2.25, 1), "-2.2");
    assert_eq!(fmt_f(2.675, 2), "2.67");
    assert_eq!(fmt_f(f64::NEG_INFINITY, 1), "-inf");
    assert_eq!(round_n(2.0005, 3), 2.001);
    assert_eq!(round_n(0.0625, 3), 0.062);
    assert_eq!(round_n(6.2004, 3), 6.2);
}

#[test]
fn python_float_text() {
    for (s, v) in [("5", 5.0), (" -14 ", -14.0), ("1e3", 1000.0), (".5", 0.5), ("1_0", 10.0), ("+3", 3.0)] {
        assert_eq!(py_float(s), Some(v), "{s}");
    }
    assert!(py_float("nan").unwrap().is_nan());
    assert_eq!(py_float("-inf"), Some(f64::NEG_INFINITY));
    for s in ["", "abc", "1__0", "_1", "1:x=1", "--5", "0x10", "True"] {
        assert_eq!(py_float(s), None, "{s}");
    }
}

#[test]
fn json_layout_is_python_indent_1() {
    let j = Json::obj(vec![
        ("a", Json::Int(1)),
        ("b", Json::List(vec![Json::Float(1.0), Json::Float(f64::NEG_INFINITY)])),
        ("c", Json::Obj(vec![])),
        ("d", Json::List(vec![])),
        ("e", Json::s("x\"y\u{3042}\n")),
        ("f", Json::Bool(true)),
    ]);
    let want = "{\n \"a\": 1,\n \"b\": [\n  1.0,\n  null\n ],\n \"c\": {},\n \"d\": [],\n \"e\": \"x\\\"y\u{3042}\\n\",\n \"f\": true\n}";
    assert_eq!(dumps(&clean(j)), want);
}

#[test]
fn argument_errors_are_the_same_as_before() {
    let err = |v: &[&str]| match parse(&argv(v)) {
        Parsed::Error(m) => m,
        other => panic!("expected an error for {v:?}, got {other:?}"),
    };
    assert_eq!(err(&["check", "--target", "abc", "x"]), "argument --target: invalid float value: 'abc'");
    assert_eq!(err(&["check", "--max-still", "nan", "x"]), "argument --max-still: must be a number from 0 to 100: 'nan'");
    assert_eq!(err(&["check", "--max-still", "abc", "x"]), "argument --max-still: not a number: 'abc'");
    assert_eq!(err(&["check", "--t", "5", "x"]), "ambiguous option: --t could match --target, --tp");
    assert_eq!(err(&["check", "--json=1", "x"]), "argument --json: ignored explicit argument '1'");
    assert_eq!(err(&["check", "x", "--bogus"]), "unrecognized arguments: --bogus");
    assert_eq!(err(&["check", "x", "-o"]), "argument -o/--output: expected one argument");
    assert_eq!(err(&["foo", "x"]), "argument command: invalid choice: 'foo' (choose from 'check', 'loudness', 'normalize', 'flash', 'motion')");
    assert_eq!(err(&["check", "--standard", "zzz", "x"]), "argument --standard: invalid choice: 'zzz' (choose from 'both', 'itu', 'wcag')");
    let ok = |v: &[&str]| match parse(&argv(v)) {
        Parsed::Run(a) => a,
        other => panic!("{other:?}"),
    };
    let a = ok(&["--tar", "-20", "loudness", "x.mp4", "--json"]);
    assert_eq!((a.target, a.command.as_deref(), a.files.clone(), a.json), (-20.0, Some("loudness"), vec!["x.mp4".to_string()], true));
    assert_eq!(ok(&["check", "--target=-5", "-5", "y"]).files, ["-5", "y"]);
    assert_eq!(ok(&["normalize", "x", "-ofoo.mp4"]).output.as_deref(), Some("foo.mp4"));
    assert_eq!(ok(&["check", "--", "-x"]).files, ["-x"]);
    assert!(matches!(parse(&argv(&["-h"])), Parsed::Help));
}
