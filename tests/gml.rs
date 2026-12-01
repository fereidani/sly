#![allow(missing_docs)]

mod common;

use common::{DOCS, squeeze, squeeze_with};
use sly::Lang;

#[test]
fn strings_templates_and_macros() {
    let src = "#macro SPEED 4 // px\n#region Setup\n/// @desc Moves.\nvar s = @\"C:\\dir\\\" + @'a\n// kept'; // c\nvar t = $\"x {f(\"}\")} y\"; // c\nvar u = m[$ \"key\"] + #FF0000;\n#endregion\n";
    assert_eq!(
        squeeze(Lang::Gml, src),
        "#macro SPEED 4\n#region Setup\nvar s = @\"C:\\dir\\\" + @'a\n// kept';\nvar t = $\"x {f(\"}\")} y\";\nvar u = m[$ \"key\"] + #FF0000;\n#endregion\n"
    );
    assert!(squeeze_with(Lang::Gml, src, DOCS).contains("/// @desc Moves."));
}

#[test]
fn feather_directives_stay() {
    let src = "// Feather disable GM1041\nx = 1; // c\n";
    assert_eq!(
        squeeze(Lang::Gml, src),
        "// Feather disable GM1041\nx = 1;\n"
    );
}

#[test]
fn extension_selects_gml() {
    assert_eq!(Lang::from_extension("gml"), Some(Lang::Gml));
    assert_eq!(Lang::from_name("gamemaker"), Some(Lang::Gml));
}
