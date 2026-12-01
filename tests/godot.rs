#![allow(missing_docs)]

mod common;

use common::{DOCS, attempt, squeeze, squeeze_with};
use sly::{Anomaly, Lang, Options, Outcome};

#[test]
fn gdscript_keeps_blocks_and_drops_comments() {
    let src = "extends Node\n## A documented member.\n@export var speed := 4.0 # px\n\nfunc _ready() -> void:\n\t# set up\n\tif speed > 0:\n\t\tprint($Sprite2D/Anim, %Unique, &\"name\", ^\"path\")\n";
    assert_eq!(
        squeeze(Lang::GdScript, src),
        "extends Node\n@export var speed := 4.0\nfunc _ready() -> void:\n if speed > 0:\n  print($Sprite2D/Anim, %Unique, &\"name\", ^\"path\")\n"
    );
    assert!(
        squeeze_with(Lang::GdScript, src, DOCS)
            .contains("## A documented member.")
    );
}

#[test]
fn gdscript_lambdas_in_brackets_keep_their_bodies() {
    // A lambda's body is an indented block even inside parentheses, and a
    // line indented less than the body ends it.
    let src = "func f():\n\tbutton.pressed.connect(func():\n\t\tprint(\"a\")\n\t\tif x:\n\t\t\tprint(\"b\")\n\t)\n\tvar d = {\n\t\t\"a\": 1,\n\t}\n";
    assert_eq!(
        squeeze(Lang::GdScript, src),
        "func f():\n button.pressed.connect(func():\n  print(\"a\")\n  if x:\n   print(\"b\")\n )\n var d = {\"a\": 1,}\n"
    );
}

#[test]
fn gdscript_strings_span_lines_and_raw_ones_keep_backslashes() {
    let src = "func f():\n\tprint(\"line one\n\t\t# not a comment\")\n\tprint(r\"\\\" # still a string\")\n";
    assert_eq!(
        squeeze(Lang::GdScript, src),
        "func f():\n print(\"line one\n\t\t# not a comment\")\n print(r\"\\\" # still a string\")\n"
    );
}

#[test]
fn gdscript_continuations_pass_over_comment_lines() {
    let src =
        "func f():\n\tif x == 0 \\\n\t\t\t# why\n\n\t\t\tand y:\n\t\tpass\n";
    assert_eq!(
        squeeze(Lang::GdScript, src),
        "func f():\n if x == 0 \\\n and y:\n  pass\n"
    );
}

#[test]
fn gdscript_refuses_a_lone_carriage_return() {
    let src = "func f():\n\tpass # a\rb\n";
    let (outcome, out) = attempt(Lang::GdScript, src, Options::default());
    assert_eq!(out, src);
    assert!(matches!(
        outcome,
        Outcome::Verbatim {
            anomaly: Anomaly::AmbiguousComment,
            ..
        }
    ));
}

#[test]
fn godot_shaders_keep_their_preprocessor() {
    let src = "shader_type spatial;\n#include \"res://common.gdshaderinc\"\n// albedo\nuniform vec4 color : source_color = vec4(1.0); /* tint */\nvoid fragment() {\n\tALBEDO = color.rgb;\n}\n";
    assert_eq!(
        squeeze(Lang::GodotShader, src),
        "shader_type spatial;\n#include \"res://common.gdshaderinc\"\nuniform vec4 color : source_color = vec4(1.0);\nvoid fragment() {\nALBEDO = color.rgb;\n}\n"
    );
}

#[test]
fn godot_resources_drop_semicolon_comments() {
    let src = "; Engine configuration file.\n; It's best edited using the editor UI.\n\n[application]\n\nconfig/name=\"Demo\"\n\n[node name=\"Root\" type=\"Node2D\"]\nscript/source = \"extends Node\n; not a comment\n\"\n";
    assert_eq!(
        squeeze(Lang::GodotResource, src),
        "[application]\nconfig/name=\"Demo\"\n[node name=\"Root\" type=\"Node2D\"]\nscript/source = \"extends Node\n; not a comment\n\"\n"
    );
}

#[test]
fn godot_files_are_known_by_extension() {
    assert_eq!(Lang::from_extension("gd"), Some(Lang::GdScript));
    assert_eq!(Lang::from_extension("gdshader"), Some(Lang::GodotShader));
    assert_eq!(Lang::from_extension("gdshaderinc"), Some(Lang::GodotShader));
    for ext in ["tscn", "tres", "godot", "gdextension", "gdns", "gdnlib"] {
        assert_eq!(
            Lang::from_extension(ext),
            Some(Lang::GodotResource),
            "{ext}"
        );
    }
    assert_eq!(Lang::from_file_name("SCsub"), Some(Lang::Python));
    assert_eq!(Lang::from_file_name("SConstruct"), Some(Lang::Python));
}
