#![allow(missing_docs)]

mod common;

use common::squeeze;
use sly::Lang;

#[test]
fn interpolated_strings_and_type_check_modes() {
    let src = "--!strict\n-- c\nlocal n: number = 1 --[[ c ]]\nprint(`n = {n} -- {`{\"}\"}`} \\{`)\n";
    assert_eq!(
        squeeze(Lang::Luau, src),
        "--!strict\nlocal n: number = 1\nprint(`n = {n} -- {`{\"}\"}`} \\{`)\n"
    );
}

#[test]
fn lua_files_may_hold_luau_strings() {
    // Roblox projects name Luau files `.lua`; Lua itself never has a
    // backquote outside a string or comment.
    let src = "print(`a -- b`) -- c\n";
    assert_eq!(squeeze(Lang::Lua, src), "print(`a -- b`)\n");
}

#[test]
fn extension_selects_luau() {
    assert_eq!(Lang::from_extension("luau"), Some(Lang::Luau));
    assert_eq!(Lang::from_extension("rockspec"), Some(Lang::Lua));
}

#[test]
fn long_bracket_comment_in_interpolated_code_may_hold_braces() {
    let src = "local s = `a{ --[[ } ]] 1 }b` -- c\n";
    assert_eq!(squeeze(Lang::Luau, src), "local s = `a{ --[[ } ]] 1 }b`\n");
}
