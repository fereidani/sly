#![allow(missing_docs)]

mod common;

use common::{TIGHT, attempt, squeeze, squeeze_with};
use sly::{Anomaly, Lang, Options, Outcome};

fn refused(lang: Lang, src: &str) -> Option<Anomaly> {
    let (outcome, out) = attempt(lang, src, Options::default());
    assert_eq!(out, src, "a refused file is copied unchanged");
    match outcome {
        Outcome::Verbatim { anomaly, .. } => Some(anomaly),
        Outcome::Compressed => None,
    }
}

#[test]
fn glsl_keeps_directives_and_drops_comments() {
    let src = "#version 450\n// A vertex shader.\nlayout(location = 0) in vec3 pos; /* position */\nvoid main() {\n    gl_Position = vec4(pos, 1.0); // to clip space\n}\n";
    assert_eq!(
        squeeze(Lang::Glsl, src),
        "#version 450\nlayout(location = 0) in vec3 pos;\nvoid main() {\ngl_Position = vec4(pos, 1.0);\n}\n"
    );
}

#[test]
fn glsl_keeps_a_comment_a_splice_continues() {
    // GLSL before 4.20 and ES 3.00 ends the comment at its first line, so
    // it stays as written; HLSL splices like C.
    let src = "float a; // see \\\nfloat b;\nfloat c;\n";
    assert_eq!(squeeze(Lang::Glsl, src), src);
    assert_eq!(squeeze(Lang::Hlsl, src), "float a;\nfloat c;\n");
}

#[test]
fn glsl_refuses_a_block_comment_closed_through_a_splice() {
    let src = "/* note *\\\n/ float x;\n";
    assert_eq!(refused(Lang::Glsl, src), Some(Anomaly::AmbiguousComment));
    assert_eq!(squeeze(Lang::Hlsl, src), "float x;\n");
}

#[test]
fn glsl_extensions_shared_with_other_files_are_checked() {
    // A make fragment and a completion script also end in `.frag` and
    // `.comp`; engine directives such as Godot's still pass.
    let make = "# Zend\n\n$(builddir)/a.lo: b.h\n";
    assert_eq!(refused(Lang::Glsl, make), Some(Anomaly::OtherLanguage));
    let script = "#!/bin/sh\necho hi\n";
    assert_eq!(refused(Lang::Glsl, script), Some(Anomaly::OtherLanguage));
    let godot = "#[vertex]\n#VERSION_DEFINES\nvoid main() {} // c\n";
    assert_eq!(
        squeeze(Lang::Glsl, godot),
        "#[vertex]\n#VERSION_DEFINES\nvoid main() {}\n"
    );
}

#[test]
fn hlsl_attributes_semantics_and_annotations() {
    let src = "// Compute shader.\n[numthreads(8, 8, 1)]\nvoid CSMain(uint3 id : SV_DispatchThreadID) {\n    Result[id.xy] = float4(1, 0, 0, 1); // red\n}\nfloat4 c < string UIName = \"a // b\"; > = 0; // c\n";
    assert_eq!(
        squeeze(Lang::Hlsl, src),
        "[numthreads(8, 8, 1)]\nvoid CSMain(uint3 id : SV_DispatchThreadID) {\nResult[id.xy] = float4(1, 0, 0, 1);\n}\nfloat4 c < string UIName = \"a // b\"; > = 0;\n"
    );
}

#[test]
fn metal_attributes_and_headers() {
    let src = "#include <metal_stdlib>\nusing namespace metal; // all of it\nkernel void fill(device float *out [[buffer(0)]], uint id [[thread_position_in_grid]]) {\n    out[id] = 1.0; /* done */\n}\n";
    assert_eq!(
        squeeze(Lang::Metal, src),
        "#include <metal_stdlib>\nusing namespace metal;\nkernel void fill(device float *out [[buffer(0)]], uint id [[thread_position_in_grid]]) {\nout[id] = 1.0;\n}\n"
    );
}

#[test]
fn slang_imports_generics_and_attributes() {
    let src = "// Shader entry.\nimport common;\n[shader(\"compute\")]\n[numthreads(4, 1, 1)]\nvoid main<T : IFoo>(uint3 tid : SV_DispatchThreadID) { /* empty */ }\n";
    assert_eq!(
        squeeze(Lang::Slang, src),
        "import common;\n[shader(\"compute\")]\n[numthreads(4, 1, 1)]\nvoid main<T : IFoo>(uint3 tid : SV_DispatchThreadID) { }\n"
    );
}

#[test]
fn wgsl_nested_comments_and_preprocessor_lines() {
    // Engines such as Bevy run a line-based preprocessor over WGSL, so its
    // `#` lines stay on their own even inside parentheses.
    let src = "// Bindings.\n@group(0) @binding(0) var<uniform> u: U; /* a /* nested */ comment */\nfn f(\n    a: u32,\n#ifdef X\n    b: u32,\n#endif\n) -> u32 { return a; } // done\n";
    assert_eq!(
        squeeze(Lang::Wgsl, src),
        "@group(0) @binding(0) var<uniform> u: U;\nfn f(a: u32,\n#ifdef X\nb: u32,\n#endif\n) -> u32 { return a; }\n"
    );
}

#[test]
fn wgsl_quoted_import_paths_stay_whole() {
    let src =
        "#import \"https://example.com/a.wgsl\"::{f, g} // c\nfn main() {}\n";
    assert_eq!(
        squeeze(Lang::Wgsl, src),
        "#import \"https://example.com/a.wgsl\"::{f, g}\nfn main() {}\n"
    );
}

#[test]
fn wgsl_refuses_line_breaks_beyond_lf_and_cr() {
    // WGSL ends this comment at the form feed, before `b`.
    let src = "fn f() {} // a\x0cb\n";
    assert_eq!(refused(Lang::Wgsl, src), Some(Anomaly::AmbiguousComment));
    let src = "fn f() {} // a\u{2028}b\n";
    assert_eq!(refused(Lang::Wgsl, src), Some(Anomaly::AmbiguousComment));
}

#[test]
fn wgsl_tight_keeps_operators_apart() {
    let src = "fn f(a: u32, b: u32) -> u32 {\n    return a - -b; // c\n}\n";
    assert_eq!(
        squeeze_with(Lang::Wgsl, src, TIGHT),
        "fn f(a:u32,b:u32)->u32{\nreturn a- -b;\n}\n"
    );
}

#[test]
fn shaderlab_blocks_and_embedded_programs() {
    let src = "Shader \"Custom/Tint\" {\n    Properties { _Color (\"Color\", Color) = (1,1,1,1) } // tint\n    SubShader {\n        Pass {\n            CGPROGRAM\n            #pragma vertex vert\n            #include \"UnityCG.cginc\" // helpers\n            fixed4 _Color; /* c */\n            ENDCG\n        }\n    }\n    Fallback \"Diffuse\"\n}\n";
    assert_eq!(
        squeeze(Lang::ShaderLab, src),
        "Shader \"Custom/Tint\" {\nProperties { _Color (\"Color\", Color) = (1,1,1,1) }\nSubShader {\nPass {\nCGPROGRAM\n#pragma vertex vert\n#include \"UnityCG.cginc\"\nfixed4 _Color;\nENDCG\n}\n}\nFallback \"Diffuse\"\n}\n"
    );
}

#[test]
fn shader_files_are_known_by_extension_and_name() {
    let glsl = [
        "glsl", "vert", "frag", "geom", "tesc", "tese", "comp", "mesh", "task",
        "rgen", "rint", "rahit", "rchit", "rmiss", "rcall", "vsh", "fsh",
        "gsh",
    ];
    for ext in glsl {
        assert_eq!(Lang::from_extension(ext), Some(Lang::Glsl), "{ext}");
    }
    for ext in ["hlsl", "hlsli", "fx", "fxh", "cg", "cginc", "usf", "ush"] {
        assert_eq!(Lang::from_extension(ext), Some(Lang::Hlsl), "{ext}");
    }
    assert_eq!(Lang::from_extension("metal"), Some(Lang::Metal));
    assert_eq!(Lang::from_extension("slang"), Some(Lang::Slang));
    assert_eq!(Lang::from_extension("slangh"), Some(Lang::Slang));
    assert_eq!(Lang::from_extension("wgsl"), Some(Lang::Wgsl));
    assert_eq!(Lang::from_extension("shader"), Some(Lang::ShaderLab));
    assert_eq!(Lang::from_file_name("Makefile.frag"), Some(Lang::Make));
    for (name, lang) in [
        ("glsl", Lang::Glsl),
        ("hlsl", Lang::Hlsl),
        ("cg", Lang::Hlsl),
        ("metal", Lang::Metal),
        ("msl", Lang::Metal),
        ("slang", Lang::Slang),
        ("wgsl", Lang::Wgsl),
        ("webgpu", Lang::Wgsl),
    ] {
        assert_eq!(Lang::from_name(name), Some(lang), "{name}");
        assert_eq!(lang.fence(), lang.name());
    }
}
