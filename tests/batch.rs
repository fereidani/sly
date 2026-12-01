#![allow(missing_docs)]

mod common;

use common::{attempt, squeeze};
use sly::{Anomaly, Lang, Options, Outcome};

fn refused(src: &str) -> Option<Anomaly> {
    let (outcome, out) = attempt(Lang::Batch, src, Options::default());
    assert_eq!(out, src, "a refused file is copied unchanged");
    match outcome {
        Outcome::Verbatim { anomaly, .. } => Some(anomaly),
        Outcome::Compressed => None,
    }
}

#[test]
fn lines_stay_as_written_but_for_indentation() {
    // Spacing inside a line is data: `set` keeps trailing blanks and
    // `echo` keeps runs of them.
    let src =
        "@echo off\r\n\r\n    set NAME=a b  \r\n    echo  x   y\r\n:label\r\n";
    assert_eq!(
        squeeze(Lang::Batch, src),
        "@echo off\nset NAME=a b  \necho  x   y\n:label\n"
    );
}

#[test]
fn comment_lines_go_once_echo_is_off() {
    // `cmd.exe` shows a REM line while echo is on, unless `@` hides it.
    let src = "rem shown\n@rem hidden\n:: label comment\n@echo off\nrem hidden too\necho on\nrem shown again\n";
    assert_eq!(
        squeeze(Lang::Batch, src),
        "rem shown\n@echo off\necho on\nrem shown again\n"
    );
}

#[test]
fn comments_that_may_act_stay() {
    let src = "@echo off\nif 1==1 (\n  :: inside a block\n  rem also inside\n)\nrem a > b\nrem path %~dp0\nrem joined ^\necho part of the comment\n";
    assert_eq!(
        squeeze(Lang::Batch, src),
        "@echo off\nif 1==1 (\n:: inside a block\nrem also inside\n)\nrem a > b\nrem path %~dp0\nrem joined ^\necho part of the comment\n"
    );
}

#[test]
fn caret_continuations_keep_leading_blanks_and_empty_lines() {
    let src = "@echo off\r\necho one ^\r\n   two\r\nset LF=^\r\n\r\n\r\necho done\r\n";
    assert_eq!(
        squeeze(Lang::Batch, src),
        "@echo off\necho one ^\n   two\nset LF=^\n\necho done\n"
    );
}

#[test]
fn label_comments_stay_when_a_jump_may_reach_them() {
    let src = "@echo off\ngoto ::x\n::x\necho reached\n";
    assert_eq!(squeeze(Lang::Batch, src), src);
}

#[test]
fn scripts_that_name_their_own_path_are_refused() {
    let src = "@echo off\r\ncscript //nologo //e:jscript \"%~f0\"\r\nexit /b\r\nWScript.Echo('hi');\r\n";
    assert_eq!(refused(src), Some(Anomaly::OtherLanguage));
    let src = "@python -x %0 %*\n  print('indented')\n";
    assert_eq!(refused(src), Some(Anomaly::OtherLanguage));
    // The directory or name alone reads nothing, nor does a line that only
    // prints the path.
    let src = "@echo off\ncd /d \"%~dp0\"\necho %~nx0\necho Usage: %0 file\n";
    assert_eq!(squeeze(Lang::Batch, src), src);
}

#[test]
fn extensions_and_names_select_batch() {
    assert_eq!(Lang::from_extension("bat"), Some(Lang::Batch));
    assert_eq!(Lang::from_extension("cmd"), Some(Lang::Batch));
    assert_eq!(Lang::from_name("bat"), Some(Lang::Batch));
    assert_eq!(Lang::Batch.fence(), "batch");
}
