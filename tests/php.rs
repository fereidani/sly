#![allow(missing_docs)]

mod common;

use common::{DOCS, TIGHT, squeeze, squeeze_with};
use sly::{Lang, Options};

fn php(src: &str) -> String {
    squeeze(Lang::Php, src)
}

#[test]
fn inline_html_ends_where_the_file_does() {
    assert_eq!(php("<p>404: Not Found</p>"), "<p>404: Not Found</p>");
    assert_eq!(
        php("<?xml version=\"1.0\"?>\n<a>  b </a>\n"),
        "<?xml version=\"1.0\"?>\n<a> b </a>\n"
    );
}

#[test]
fn templates_compress_their_html() {
    let src = "<?php $a = 1; ?>\n<!-- list -->\n<ul class=\"<?= $c ?>\">\n    <?php foreach ($a as $i): ?>\n        <li>   <?= $i ?>   </li>\n    <?php endforeach; ?>\n</ul>\n";
    assert_eq!(
        php(src),
        "<?php $a = 1; ?>\n\n<ul class=\"<?= $c ?>\">\n<?php foreach ($a as $i): ?>\n <li> <?= $i ?> </li>\n<?php endforeach; ?>\n</ul>\n"
    );
}

#[test]
fn html_that_php_cuts_open_stays_exact() {
    // PHP inside a script or a comment still runs, so neither may be
    // rewritten around it.
    let src = "<script>\n  var d = <?= json_encode($d) ?>;\n  // js\n</script>\n<!-- <?= $x ?>  -->\n<p>  a</p>\n";
    assert_eq!(
        php(src),
        "<script>\n  var d = <?= json_encode($d) ?>;\n  // js\n</script>\n<!-- <?= $x ?>  -->\n<p> a</p>\n"
    );
}

#[test]
fn whitespace_between_php_blocks_is_output() {
    // Stray output before a header call is a bug worth seeing.
    let src = "\n<?php header('X: 1'); ?>\n\n  <?php exit; ?>\n";
    assert_eq!(php(src), src);
}

#[test]
fn line_comments_end_at_close_tag() {
    let src = "<?php echo 1; // c ?> <b>html // kept</b>\n";
    assert_eq!(php(src), "<?php echo 1; ?> <b>html // kept</b>\n");
}

#[test]
fn attributes_are_not_comments() {
    let src = "<?php\n#[Route(\"/a\")] # trailing\nfunction a() {}\n";
    assert_eq!(php(src), "<?php\n#[Route(\"/a\")]\nfunction a() {}\n");
}

#[test]
fn heredocs_and_nowdocs() {
    let src = "<?php\n$h = <<<EOT\n  body // x\n    {$a[\"k\"]}\n  EOT; // c\n$n = <<<'N'\n/* y */\nN;\n";
    assert_eq!(
        php(src),
        "<?php\n$h = <<<EOT\n  body // x\n    {$a[\"k\"]}\n  EOT;\n$n = <<<'N'\n/* y */\nN;\n"
    );
}

#[test]
fn interpolation_nests_quotes() {
    let src = "<?php\necho \"v: {$a[\"k\"]} // no\"; // yes\n";
    assert_eq!(php(src), "<?php\necho \"v: {$a[\"k\"]} // no\";\n");
}

#[test]
fn annotation_docblocks_are_kept() {
    let src = "<?php\n/** @param int $x */\n/** @IsGranted(\"ROLE_ADMIN\") */\nfunction f($x) {}\n";
    assert_eq!(
        php(src),
        "<?php\n/** @IsGranted(\"ROLE_ADMIN\") */\nfunction f($x) {}\n"
    );
    assert_eq!(squeeze_with(Lang::Php, src, DOCS), src);
}

#[test]
fn tight_keeps_open_tag_and_namespace_spaces() {
    let src = "<?php (new \\Foo)->bar($a . 1 . $b);\n";
    assert_eq!(
        squeeze_with(Lang::Php, src, TIGHT),
        "<?php (new \\Foo)->bar($a. 1 .$b);\n"
    );
}

#[test]
fn data_after_halt_compiler_is_copied() {
    let src = "<?php\n__halt_compiler(); // raw\n  data   ";
    assert_eq!(php(src), "<?php\n__halt_compiler(); // raw\n  data   ");
}

#[test]
fn phpunit_lowercase_tags_stay() {
    let src = "<?php\nclass T {\n    /**\n     * @dataProvider cases\n     */\n    function a() {}\n    /** @return int */\n    function b() {}\n}\n";
    assert_eq!(
        squeeze(Lang::Php, src),
        "<?php\nclass T {\n/**\n* @dataProvider cases\n*/\nfunction a() {}\nfunction b() {}\n}\n"
    );
}

#[test]
fn tight_keeps_page_space_before_open_tag() {
    let src = "<p>Hello <?= \"Bob\" ?></p>\n";
    assert_eq!(
        squeeze_with(Lang::Php, src, TIGHT),
        "<p>Hello <?=\"Bob\"?></p>\n"
    );
}

#[test]
fn page_whitespace_after_swallowed_break_stays() {
    // PHP drops the line break after `?>`, so the page shows only what
    // follows it.
    let src = "a<?php ?>\n\nb<?php ?>\n  c";
    assert_eq!(php(src), "a<?php ?>\n\nb<?php ?>\n c");
    assert_eq!(php("a<?php ?>\nb"), "a<?php ?>\nb");
}

#[test]
fn comments_inside_interpolation_hide_braces() {
    let src = "<?php\necho \"{$a['k'] /* }\" */ }  y\"; // c\necho \"{$a # }\n}  z\";\n";
    assert_eq!(
        php(src),
        "<?php\necho \"{$a['k'] /* }\" */ }  y\";\necho \"{$a # }\n}  z\";\n"
    );
}

#[test]
fn heredoc_label_inside_interpolation_is_code() {
    let src = "<?php\n$h = <<<EOT\n  {$a[\nEOT\n  ]}  b\n  EOT; // c\n";
    assert_eq!(
        php(src),
        "<?php\n$h = <<<EOT\n  {$a[\nEOT\n  ]}  b\n  EOT;\n"
    );
}

#[test]
fn docblock_that_replaces_a_kept_one_stays() {
    // A declaration takes the last docblock before it, so dropping a
    // later one would hand it the annotation instead.
    let src = "<?php\n/** @A */\n/** a */\nfunction f() {}\n/** @B */\n$x = 1;\n/** b */\nfunction g() {}\n/** @C */\nclass K {}\n/** c */\nfunction h() {}\n";
    assert_eq!(
        php(src),
        "<?php\n/** @A */\n/** a */\nfunction f() {}\n/** @B */\n$x = 1;\n/** b */\nfunction g() {}\n/** @C */\nclass K {}\nfunction h() {}\n"
    );
    let opts = Options {
        strip_directives: true,
        ..DOCS
    };
    let src = "<?php\n/** a */\n/** @A */\nfunction f() {}\n";
    assert_eq!(squeeze_with(Lang::Php, src, opts), src);
}

#[test]
fn break_that_follows_close_tag_after_dropped_text_stays() {
    // Whitespace or an HTML comment between `?>` and a line break goes
    // away, which would leave the break where PHP swallows it.
    assert_eq!(php("<?php echo 1 ?> \nB"), "<?php echo 1 ?>\n\nB");
    assert_eq!(php("<?php echo 1 ?><!-- x -->\nB"), "<?php echo 1 ?>\n\nB");
    assert_eq!(
        php("<?php echo 1 ?>  <!-- x -->  \r\n  B"),
        "<?php echo 1 ?>\n\nB"
    );
    assert_eq!(php("<?php echo 1 ?> B"), "<?php echo 1 ?> B");
}

#[test]
fn lone_cr_after_close_tag_is_swallowed() {
    assert_eq!(php("a<?php ?>\r  b"), "a<?php ?>\r b");
    assert_eq!(php("a<?php ?>\rb"), "a<?php ?>\rb");
}

#[test]
fn namespaced_names_and_imports_leave_docblock_pending() {
    // `Enum`, `function` and `const` here are names, so the docblock
    // after them still replaces the kept one before.
    for stmt in [
        "use App\\Enum\\X;",
        "use Enum\\X;",
        "use function App\\f;",
        "use const App\\C;",
        "$x = \\Readonly\\f();",
    ] {
        let src = format!("<?php\n/** @B */\n{stmt}\n/** c */\nclass B {{}}\n");
        assert_eq!(php(&src), src);
    }
}

#[test]
fn heredoc_inside_interpolation_hides_braces() {
    let src = "<?php\n$a = \"x{$f(<<<EOT\n  } // y\n  EOT)} z\"; // c\n$b = \"{$f(<<<'N'\n}\"\nN)}\"; // d\n";
    assert_eq!(
        php(src),
        "<?php\n$a = \"x{$f(<<<EOT\n  } // y\n  EOT)} z\";\n$b = \"{$f(<<<'N'\n}\"\nN)}\";\n"
    );
    let src = "<?php\n$a = <<<A\n{$f(<<<B\n}\nA\nB)}\nA; // c\n";
    assert_eq!(php(src), "<?php\n$a = <<<A\n{$f(<<<B\n}\nA\nB)}\nA;\n");
}

#[test]
fn a_lone_carriage_return_after_a_closing_tag_starts_a_numbered_line() {
    let src = "<?php $a = 1; ?>\r<p>y</p>\r<?php $b = 2;\r";
    let opts = Options {
        line_numbers: true,
        ..Options::default()
    };
    assert_eq!(
        squeeze_with(Lang::Php, src, opts),
        "1|<?php $a = 1; ?>\r2|<p>y</p>\n3|<?php $b = 2;\n"
    );
}
