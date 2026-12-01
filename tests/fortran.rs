#![allow(missing_docs)]

mod common;

use common::{DOCS, TIGHT, attempt, squeeze, squeeze_with};
use sly::{Anomaly, Lang, Options, Outcome};

fn free(src: &str) -> String {
    squeeze(Lang::Fortran, src)
}

fn fixed(src: &str) -> String {
    squeeze(Lang::FortranFixed, src)
}

fn refused(lang: Lang, src: &str) -> Option<Anomaly> {
    match attempt(lang, src, Options::default()).0 {
        Outcome::Verbatim { anomaly, .. } => Some(anomaly),
        Outcome::Compressed => None,
    }
}

const STRIP: Options = Options {
    keep_docs: false,
    strip_directives: true,
    line_numbers: false,
    tight: false,
};

#[test]
fn free_form_drops_comments_blank_lines_and_indentation() {
    let src = "! header\n\nprogram p\n    implicit none   ! no implicit\n\n\
               \t  x = 1\nend program p\n";
    assert_eq!(
        free(src),
        "program p\nimplicit none\nx = 1\nend program p\n"
    );
}

#[test]
fn runs_of_blanks_shrink_but_never_vanish() {
    let src = "integer  ,  parameter  ::  n  =  3\nx = a .and.  .not. b\n";
    assert_eq!(
        free(src),
        "integer , parameter :: n = 3\nx = a .and. .not. b\n"
    );
    assert!(!Lang::Fortran.tight_safe());
    assert_eq!(squeeze_with(Lang::Fortran, src, TIGHT), free(src));
}

#[test]
fn literals_keep_their_bytes() {
    let src = "s = 'it''s  ! not a comment'  ! a comment\n\
               t = \"say \"\"hi\"\"  &  bye\"\nu = 'a\\'\n";
    assert_eq!(
        free(src),
        "s = 'it''s  ! not a comment'\n\
         t = \"say \"\"hi\"\"  &  bye\"\nu = 'a\\'\n"
    );
}

#[test]
fn continuation_keeps_its_ampersands() {
    let src = "call f(a, &   ! first\n        ! between\n\n     & b)\n";
    assert_eq!(free(src), "call f(a, &\n& b)\n");
}

#[test]
fn continued_line_without_ampersand_keeps_one_blank() {
    assert_eq!(free("x = a +&\n      b\n"), "x = a +&\n b\n");
    // A token split across lines resumes in the first column.
    assert_eq!(free("call fo&\no\n"), "call fo&\no\n");
    assert_eq!(free("call fo&\n    &o\n"), "call fo&\n&o\n");
}

#[test]
fn continued_literal_keeps_both_lines() {
    let src = "  s = 'abc  &\n     &  def'  ! c\n  t = 'x &\n   y'\n";
    assert_eq!(free(src), "s = 'abc  &\n     &  def'\nt = 'x &\n   y'\n");
}

#[test]
fn doubled_quote_across_a_continuation_stays_adjacent() {
    let src = "s = 'it'&\n    &'s'\n";
    assert_eq!(free(src), "s = 'it'&\n&'s'\n");
}

#[test]
fn ampersand_inside_a_line_is_code() {
    assert_eq!(free("x = 'a' // '&' ! c\n"), "x = 'a' // '&'\n");
}

#[test]
fn literal_continued_into_a_comment_line_is_refused() {
    let src = "s = 'abc&\n! note\n&def'\n";
    assert_eq!(refused(Lang::Fortran, src), Some(Anomaly::AmbiguousLiteral));
    let src = "s = 'abc&\n\n&def'\n";
    assert_eq!(refused(Lang::Fortran, src), Some(Anomaly::AmbiguousLiteral));
}

#[test]
fn unterminated_literals_are_refused() {
    for src in ["s = 'abc\n", "s = 'abc& ! c\n", "s = 'abc&"] {
        assert_eq!(
            refused(Lang::Fortran, src),
            Some(Anomaly::UnterminatedLiteral),
            "{src}"
        );
    }
}

#[test]
fn directive_comments_stay_unless_stripped() {
    let src = "  !$omp parallel do &\n  !$omp& private(i)\n\
               !$ use omp_lib\n!dir$ ivdep\n!DEC$ attributes dllexport :: f\n\
               !GCC$ unroll 4\n!$acc kernels\n!@cuf kernel do\n! plain\n";
    assert_eq!(
        free(src),
        "!$omp parallel do &\n!$omp& private(i)\n!$ use omp_lib\n\
         !dir$ ivdep\n!DEC$ attributes dllexport :: f\n!GCC$ unroll 4\n\
         !$acc kernels\n!@cuf kernel do\n"
    );
    assert_eq!(squeeze_with(Lang::Fortran, src, STRIP), "");
}

#[test]
fn trailing_sentinel_is_a_plain_comment() {
    assert_eq!(free("x = 1 !$omp barrier\n"), "x = 1\n");
}

#[test]
fn doc_comments_stay_with_keep_docs() {
    let src = "!> Adds.\n!! More.\nreal :: x !< the value\n! plain\n";
    assert_eq!(free(src), "real :: x\n");
    assert_eq!(
        squeeze_with(Lang::Fortran, src, DOCS),
        "!> Adds.\n!! More.\nreal :: x !< the value\n"
    );
}

#[test]
fn statements_separated_by_semicolons() {
    assert_eq!(free("  a = 1 ;  b = 2  ! c\n"), "a = 1 ; b = 2\n");
}

#[test]
fn hollerith_constants_keep_their_blanks() {
    let src = "data q /5hab  c/\ncall f(1, 3h  x)\n10 format(1x5ha  bc)\n";
    assert_eq!(free(src), src);
    // A name that runs into a digit is no count.
    assert_eq!(free("x = n2h  +  1\n"), "x = n2h + 1\n");
}

#[test]
fn hollerith_hiding_syntax_is_refused() {
    for src in ["data q /4ha!bc/\n", "data q /3ha'b/\n", "x = 9habc\n"] {
        assert!(refused(Lang::Fortran, src).is_some(), "{src}");
    }
}

#[test]
fn preprocessor_lines_keep_their_bytes() {
    let src = "#define  X(a) \\\n    a  +  1\n  #  if  X\nx  =  1\n#endif\n";
    assert_eq!(
        squeeze(Lang::FortranCpp, src),
        "#define  X(a) \\\n    a  +  1\n  #  if  X\nx = 1\n#endif\n"
    );
}

#[test]
fn preprocessor_comments_are_refused_when_they_may_matter() {
    let open = "x = 1 ! a /* b\ny = 2 ! */\n";
    assert_eq!(
        refused(Lang::FortranCpp, open),
        Some(Anomaly::AmbiguousComment)
    );
    assert_eq!(free(open), "x = 1\ny = 2\n");
    let splice = "x = 1 ! ends in \\\ny = 2\n";
    assert_eq!(
        refused(Lang::FortranCpp, splice),
        Some(Anomaly::AmbiguousComment)
    );
    let closed = "#include \"a.h\" /* note */\nx = 1\n";
    assert_eq!(squeeze(Lang::FortranCpp, closed), closed);
    let spans = "#if 0 /* open\n*/\n#endif\n";
    assert_eq!(
        refused(Lang::FortranCpp, spans),
        Some(Anomaly::AmbiguousComment)
    );
}

#[test]
fn line_endings() {
    assert_eq!(free("x = 1 \r\n! c\r\ny = 2\r\n"), "x = 1\ny = 2\n");
    assert_eq!(
        refused(Lang::Fortran, "x = 1\ry = 2\n"),
        Some(Anomaly::AmbiguousLiteral)
    );
    assert_eq!(free("\u{feff}x = 1 ! c\n"), "\u{feff}x = 1\n");
}

#[test]
fn source_form_switches_are_refused() {
    for src in ["!DIR$ FREEFORM\nx = 1\n", "!dec$ nofreeform\n"] {
        assert_eq!(
            refused(Lang::Fortran, src),
            Some(Anomaly::AmbiguousComment)
        );
    }
    assert_eq!(
        refused(Lang::FortranFixed, "CDIR$ FIXEDFORMLINESIZE:132\n"),
        Some(Anomaly::AmbiguousComment)
    );
}

#[test]
fn fixed_form_drops_comment_lines() {
    let src = "C comment\nc lower\n* star\n! bang\n   ! indented\n\n\
               \x20     PROGRAM P\n      END\n";
    assert_eq!(fixed(src), "      PROGRAM P\n      END\n");
}

#[test]
fn fixed_form_keeps_columns_and_drops_trailing_comments() {
    let src = "   10 X = 1   ! set\n      Y  =  2   \n\tZ = 3 ! tab\n";
    assert_eq!(fixed(src), "   10 X = 1\n      Y  =  2\n\tZ = 3\n");
}

#[test]
fn fixed_form_directives_and_docs() {
    let src = "C$OMP PARALLEL\nc$    X = 1\nCDEC$ IVDEP\n*> Doc line.\n\
               C> Doc too.\n   !$omp not here\n      X = 1 !< doc\n";
    assert_eq!(
        fixed(src),
        "C$OMP PARALLEL\nc$    X = 1\nCDEC$ IVDEP\n      X = 1\n"
    );
    assert_eq!(
        squeeze_with(Lang::FortranFixed, src, DOCS),
        "C$OMP PARALLEL\nc$    X = 1\nCDEC$ IVDEP\n*> Doc line.\nC> Doc too.\n\
         \x20     X = 1 !< doc\n"
    );
    assert_eq!(
        squeeze_with(Lang::FortranFixed, src, STRIP),
        "      X = 1\n"
    );
}

#[test]
fn bang_in_column_six_continues() {
    let src = "      CALL F(A,\n     !       B)\n";
    assert_eq!(fixed(src), src);
}

#[test]
fn fixed_literals_keep_their_bytes() {
    let src = "      S = 'A ! B'  ! C\n      T = 'IT''S'\n";
    assert_eq!(fixed(src), "      S = 'A ! B'\n      T = 'IT''S'\n");
}

#[test]
fn open_literal_keeps_trailing_blanks() {
    let src = "      S = 'OPEN   \n     1CLOSE'   \n";
    assert_eq!(fixed(src), "      S = 'OPEN   \n     1CLOSE'\n");
}

#[test]
fn open_literal_must_continue() {
    let comment = "      S = 'OPEN\nC note\n     1CLOSE'\n";
    assert_eq!(
        refused(Lang::FortranFixed, comment),
        Some(Anomaly::UnterminatedLiteral)
    );
    let initial = "      S = 'OPEN\n      X = 1\n";
    assert_eq!(
        refused(Lang::FortranFixed, initial),
        Some(Anomaly::UnterminatedLiteral)
    );
    assert_eq!(
        refused(Lang::FortranFixed, "      S = 'OPEN\n"),
        Some(Anomaly::UnterminatedLiteral)
    );
}

#[test]
fn tab_and_digit_after_an_open_literal_is_refused() {
    let src = "      S = 'OPEN\n\t1CLOSE'\n";
    assert_eq!(
        refused(Lang::FortranFixed, src),
        Some(Anomaly::AmbiguousLiteral)
    );
    let closed = "\tX = 1 +\n\t1 2\n";
    assert_eq!(fixed(closed), closed);
}

#[test]
fn text_past_column_72_stays_in_place() {
    let pad = " ".repeat(60);
    let src = format!("      X = 1{pad}00010000\n      Y = 2{pad}  ! c\n");
    assert_eq!(
        fixed(&src),
        format!("      X = 1{pad}00010000\n      Y = 2\n")
    );
}

#[test]
fn comment_that_tabs_may_push_past_column_72_goes() {
    let code = "X".repeat(60);
    let src = format!("\t{code}\t! c\n");
    assert_eq!(fixed(&src), format!("\t{code}\n"));
}

#[test]
fn literal_that_tabs_may_push_past_column_72_is_refused() {
    let code = "X".repeat(60);
    let src = format!("\t{code}\t'ABCDEFG'\n");
    assert_eq!(
        refused(Lang::FortranFixed, &src),
        Some(Anomaly::AmbiguousLiteral)
    );
}

#[test]
fn literal_across_column_72_is_refused() {
    let long = "A".repeat(70);
    let src = format!("      S = '{long}'\n");
    assert_eq!(
        refused(Lang::FortranFixed, &src),
        Some(Anomaly::AmbiguousLiteral)
    );
}

#[test]
fn fixed_hollerith() {
    let src = "   10 FORMAT(1X, 5HA  B , I3)\n      DATA A /2*4HAB  /\n";
    assert_eq!(fixed(src), src);
    assert_eq!(
        refused(Lang::FortranFixed, "   10 FORMAT(5HA  B!)\n"),
        Some(Anomaly::AmbiguousLiteral)
    );
    assert_eq!(
        refused(Lang::FortranFixed, "      CALL F(4HIT'S)\n"),
        Some(Anomaly::AmbiguousLiteral)
    );
    // A kind is no count, so the comment after it goes.
    assert_eq!(fixed("      REAL*8 HX ! c\n"), "      REAL*8 HX\n");
}

#[test]
fn hollerith_past_the_line_keeps_its_blanks() {
    let src = "      CALL F(8HAB  \n      X = 1\n";
    assert_eq!(fixed(src), src);
    let continued = "      CALL F(8HAB  \n     1CD)\n";
    assert_eq!(
        refused(Lang::FortranFixed, continued),
        Some(Anomaly::AmbiguousLiteral)
    );
}

#[test]
fn debug_lines_keep_their_bytes() {
    let src = "D     PRINT *, 'X'  \n      END\n";
    assert_eq!(fixed(src), "D     PRINT *, 'X'\n      END\n");
    assert_eq!(
        refused(Lang::FortranFixed, "D     PRINT *, 'X\n"),
        Some(Anomaly::AmbiguousLiteral)
    );
}

#[test]
fn fixed_preprocessor_lines() {
    let src = "#ifdef X  \n      CALL A   ! c\n#endif\n";
    assert_eq!(
        squeeze(Lang::FortranFixedCpp, src),
        "#ifdef X  \n      CALL A\n#endif\n"
    );
}

#[test]
fn fixed_byte_order_mark_is_refused() {
    assert_eq!(
        refused(Lang::FortranFixed, "\u{feff}      X = 1\n"),
        Some(Anomaly::Encoding)
    );
}

#[test]
fn quote_in_the_label_field_is_refused() {
    assert_eq!(
        refused(Lang::FortranFixed, "  'A ! B'\n"),
        Some(Anomaly::AmbiguousLiteral)
    );
}

#[test]
fn bang_in_the_label_field_starts_a_comment() {
    assert_eq!(fixed("   10 !it's\n"), "   10\n");
}

#[test]
fn output_is_stable() {
    let src = "program p\n  s = 'a&\n    &b' ! c\n  x = y &\n     + z\nend\n";
    let once = free(src);
    assert_eq!(free(&once), once);
    let src = "C c\n      S = 'OPEN   \n     1CLOSE'\n   10 X = 1 ! c\n";
    let once = fixed(src);
    assert_eq!(fixed(&once), once);
}

#[test]
fn extensions_pick_the_form_and_the_preprocessor() {
    for ext in ["f90", "f95", "f03", "f08"] {
        assert_eq!(Lang::from_extension(ext), Some(Lang::Fortran), "{ext}");
    }
    for ext in ["F90", "F95", "F03", "F08"] {
        assert_eq!(Lang::from_extension(ext), Some(Lang::FortranCpp));
    }
    for ext in ["f", "for", "ftn", "f77", "F77"] {
        assert_eq!(Lang::from_extension(ext), Some(Lang::FortranFixed));
    }
    for ext in ["F", "FOR", "FTN", "fpp", "FPP"] {
        assert_eq!(Lang::from_extension(ext), Some(Lang::FortranFixedCpp));
    }
    assert_eq!(Lang::from_name("fortran"), Some(Lang::Fortran));
    assert_eq!(Lang::from_name("f77"), Some(Lang::FortranFixed));
    assert_eq!(Lang::Fortran.fence(), "fortran");
    assert_eq!(Lang::FortranFixedCpp.fence(), "fortran");
}
