#![allow(missing_docs)]

use sly::Lang;

#[test]
fn engine_and_tool_files_map_to_known_languages() {
    for (ext, lang) in [
        ("uss", Lang::Css),
        ("uxml", Lang::Xml),
        ("asmdef", Lang::Json),
        ("asmref", Lang::Json),
        ("inputactions", Lang::Json),
        ("compute", Lang::Hlsl),
        ("raytrace", Lang::Hlsl),
        ("uproject", Lang::Json),
        ("uplugin", Lang::Json),
        ("tmx", Lang::Xml),
        ("axaml", Lang::Xml),
        ("vcxproj", Lang::Xml),
        ("ino", Lang::Cpp),
        ("csx", Lang::CSharp),
        ("cake", Lang::CSharp),
        ("podspec", Lang::Ruby),
        ("bzl", Lang::Python),
        ("bazel", Lang::Python),
        ("star", Lang::Python),
        ("gyp", Lang::Python),
        ("gypi", Lang::Python),
    ] {
        assert_eq!(Lang::from_extension(ext), Some(lang), "{ext}");
    }
    for (name, lang) in [
        ("BUILD", Lang::Python),
        ("WORKSPACE", Lang::Python),
        ("BUCK", Lang::Python),
        ("Tiltfile", Lang::Python),
        ("SConstruct", Lang::Python),
        ("SConscript", Lang::Python),
        ("Berksfile", Lang::Ruby),
    ] {
        assert_eq!(Lang::from_file_name(name), Some(lang), "{name}");
    }
    assert_eq!(Lang::from_name("starlark"), Some(Lang::Python));
}
