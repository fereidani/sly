#![allow(missing_docs)]

mod common;

use common::{DOCS, TIGHT, attempt, squeeze, squeeze_with};
use sly::{Anomaly, Lang, Options, Outcome};

fn mk(src: &str) -> String {
    squeeze(Lang::Make, src)
}

fn unchanged(src: &str) -> Option<Anomaly> {
    match attempt(Lang::Make, src, Options::default()).0 {
        Outcome::Verbatim { anomaly, .. } => Some(anomaly),
        Outcome::Compressed => None,
    }
}

#[test]
fn comments_and_blank_lines_go() {
    let src = "# header\n\n   # indented\nall: x\n\n\n\t@true\n";
    assert_eq!(mk(src), "all: x\n\t@true\n");
}

#[test]
fn shebang_stays() {
    assert_eq!(
        mk("#!/usr/bin/make -f\n# c\nall:\n"),
        "#!/usr/bin/make -f\nall:\n"
    );
}

#[test]
fn a_comment_ending_in_a_backslash_continues() {
    let src = "# note \\\nX = 1\nY = 2\n";
    assert_eq!(mk(src), "Y=2\n");
}

#[test]
fn recipe_lines_keep_their_bytes() {
    let src =
        "all:\n\t@echo '#' a  # shell comment  \n\techo a \\\n\t    b\n\t\n";
    assert_eq!(mk(src), src);
}

#[test]
fn tab_lines_outside_rules_keep_their_bytes() {
    let src = "ifdef X\n\tY = 1   # c\nendif\n";
    assert_eq!(mk(src), src);
}

#[test]
fn spaces_before_a_value_comment_stay() {
    assert_eq!(mk("X = a   # c\n"), "X=a   \n");
    assert_eq!(mk("X = a   \n"), "X=a   \n");
    assert_eq!(mk("all: a   # c\n"), "all: a\n");
}

#[test]
fn escaped_trailing_space_stays() {
    assert_eq!(mk("all: a\\  # c\n"), "all: a\\  \n");
}

#[test]
fn escaped_hash_is_text() {
    assert_eq!(mk("X = a\\#b # c\n"), "X=a\\#b \n");
    assert_eq!(mk("X = a\\\\#b\n"), "X=a\\\\#b\n");
}

#[test]
fn hash_in_a_reference_stays() {
    // GNU make 4.3 and later read no comment inside `$(...)`, earlier
    // versions and BSD make do.
    let src = "X = $(subst #,a,b) # c\nY = ${Z:[#]} # c\nW = $# # c\n";
    assert_eq!(mk(src), "X=$(subst #,a,b) # c\nY=${Z:[#]} # c\nW=$# # c\n");
}

#[test]
fn reference_before_a_comment_is_unambiguous() {
    assert_eq!(mk("CFLAGS += $(A) # c\n"), "CFLAGS+=$(A) \n");
}

#[test]
fn bsd_bracket_hash_stays() {
    assert_eq!(mk("X = [#] # c\n"), "X=[#] # c\n");
}

#[test]
fn semicolon_recipes_keep_their_bytes() {
    let src = "all: ; echo # hi \\\n   there\n";
    assert_eq!(mk(src), src);
}

#[test]
fn define_bodies_keep_their_bytes() {
    let src = "define BODY\n# kept\n  indented\n\n\tendef\nendef#x\n  define INNER\n  endef\nendef # c\n# gone\n";
    assert_eq!(
        mk(src),
        "define BODY\n# kept\n  indented\n\n\tendef\nendef#x\n  define INNER\n  endef\nendef # c\n"
    );
}

#[test]
fn define_with_modifiers_and_continuations() {
    let src = "override \\\n  define X =\n# kept\nendef\n";
    assert_eq!(mk(src), src);
    let src = "\texport define Y\n# kept\nendef\n";
    assert_eq!(mk(src), src);
}

#[test]
fn continuation_indentation_goes() {
    let src = "SRCS =   a.c \\\n\t\tb.c \\\n    c.c\n";
    assert_eq!(mk(src), "SRCS=a.c \\\nb.c \\\nc.c\n");
}

#[test]
fn only_simple_assignments_lose_spacing() {
    let src = "X != date\nY ::= 1\nexport Z = 2\nA.b-c ?= 3\n";
    assert_eq!(mk(src), "X != date\nY ::= 1\nexport Z = 2\nA.b-c?=3\n");
    assert_eq!(mk(".X = 1\n"), ".X = 1\n");
}

#[test]
fn indentation_goes_except_where_bsd_make_reads_it() {
    let src = "  ifeq ($(A),b)\n    X = 1\n  endif\n  .if 1\n  include a.mk\n  export B\n";
    assert_eq!(
        mk(src),
        "ifeq ($(A),b)\nX=1\nendif\n  .if 1\n  include a.mk\n  export B\n"
    );
}

#[test]
fn conditional_spacing_stays() {
    let src = "ifeq (a  b, $(X))   # c\nendif\n";
    assert_eq!(mk(src), "ifeq (a  b, $(X))   \nendif\n");
}

#[test]
fn another_recipe_prefix_copies_the_file() {
    assert_eq!(
        unchanged(".RECIPEPREFIX = >\nall:\n> echo\n"),
        Some(Anomaly::Indentation)
    );
}

#[test]
fn carriage_returns_copy_the_file() {
    assert_eq!(
        unchanged("X = 1 \\\r\n  2\r\n"),
        Some(Anomaly::AmbiguousLiteral)
    );
}

#[test]
fn makefiles_that_read_themselves_keep_comments() {
    let src = "## build: compile\nbuild: ## compile\n\t@grep '##' $(MAKEFILE_LIST)\n# note\n";
    assert_eq!(mk(src), src);
}

#[test]
fn double_hash_comments_are_docs() {
    let src = "## build things\nbuild: ## compile\n\tcc\n";
    assert_eq!(mk(src), "build:\n\tcc\n");
    assert_eq!(squeeze_with(Lang::Make, src, DOCS), src);
}

#[test]
fn makedepend_marker_stays() {
    let src = "all:\n# DO NOT DELETE\nmain.o: main.h\n";
    assert_eq!(mk(src), src);
}

#[test]
fn byte_order_mark_line_stays() {
    let src = "\u{feff}  X = 1 # c\n  Y = 2\n";
    assert_eq!(mk(src), "\u{feff}  X = 1 # c\nY=2\n");
}

#[test]
fn tight_changes_nothing_more() {
    let src = "all: a   b\n\techo  x\n";
    assert_eq!(squeeze_with(Lang::Make, src, TIGHT), mk(src));
    assert!(!Lang::Make.tight_safe());
}

#[test]
fn whitespace_line_continued_stays() {
    let src = "   \\\n\tX = 1\n";
    assert_eq!(mk(src), src);
}

#[test]
fn makefiles_are_found_by_name() {
    for name in ["Makefile", "makefile", "GNUmakefile", "BSDmakefile"] {
        assert_eq!(Lang::from_file_name(name), Some(Lang::Make));
    }
    assert_eq!(Lang::from_extension("mk"), Some(Lang::Make));
    assert_eq!(Lang::from_extension("make"), Some(Lang::Make));
    assert_eq!(Lang::from_name("makefile"), Some(Lang::Make));
    assert_eq!(Lang::Make.fence(), "makefile");
}

#[test]
fn recipe_line_starting_with_define_is_shell_text() {
    let src = "all:\n\tdefine probe 2>/dev/null\n# stripped\nVAR = 1\n";
    assert_eq!(mk(src), "all:\n\tdefine probe 2>/dev/null\nVAR=1\n");
    // Outside a rule a tab line is makefile syntax and opens a body.
    let src = "X = 1\n\tdefine probe\n# kept\nendef\n# gone\n";
    assert_eq!(mk(src), "X=1\n\tdefine probe\n# kept\nendef\n");
}
