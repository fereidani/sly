#![allow(missing_docs)]

mod common;

use common::squeeze;
use sly::Lang;

#[test]
fn godot_shaders_keep_their_preprocessor() {
    let src = "shader_type spatial;\n#include \"res://common.gdshaderinc\"\n// albedo\nuniform vec4 color : source_color = vec4(1.0); /* tint */\nvoid fragment() {\n\tALBEDO = color.rgb;\n}\n";
    assert_eq!(
        squeeze(Lang::GodotShader, src),
        "shader_type spatial;\n#include \"res://common.gdshaderinc\"\nuniform vec4 color : source_color = vec4(1.0);\nvoid fragment() {\nALBEDO = color.rgb;\n}\n"
    );
}

#[test]
fn godot_files_are_known_by_extension() {
    assert_eq!(Lang::from_extension("gdshader"), Some(Lang::GodotShader));
    assert_eq!(Lang::from_extension("gdshaderinc"), Some(Lang::GodotShader));
    assert_eq!(Lang::from_file_name("SCsub"), Some(Lang::Python));
    assert_eq!(Lang::from_file_name("SConstruct"), Some(Lang::Python));
}
