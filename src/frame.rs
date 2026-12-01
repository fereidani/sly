//! How each file is introduced in the combined output.

use std::str::FromStr;

use crate::{emit::push_decimal, lang::Lang};

/// Layout of the combined output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    /// `<file path="...">` blocks.
    Xml,
    /// A heading and a fenced code block per file.
    Markdown,
    /// A `==> path <==` line before each file.
    #[default]
    Plain,
}

impl Format {
    /// Appends `body` to `out` with the header and footer for `path`,
    /// adding a line break if `body` does not end with one.
    pub fn wrap(self, path: &str, lang: Lang, body: &[u8], out: &mut Vec<u8>) {
        let newline: &[u8] = match body.last() {
            Some(b'\n') | None => b"",
            Some(_) => b"\n",
        };
        match self {
            Self::Xml => {
                let tag = Tag::unused_in(body);
                out.push(b'<');
                tag.write(out);
                out.extend_from_slice(b" path=\"");
                escape_attribute(path, out);
                out.extend_from_slice(b"\">\n");
                out.extend_from_slice(body);
                out.extend_from_slice(newline);
                out.extend_from_slice(b"</");
                tag.write(out);
                out.extend_from_slice(b">\n");
            }
            Self::Markdown => {
                let fence = fence_len(body);
                out.extend_from_slice(b"## ");
                out.extend_from_slice(path.as_bytes());
                out.push(b'\n');
                out.resize(out.len() + fence, b'`');
                out.extend_from_slice(lang.fence().as_bytes());
                out.push(b'\n');
                out.extend_from_slice(body);
                out.extend_from_slice(newline);
                out.resize(out.len() + fence, b'`');
                out.push(b'\n');
            }
            Self::Plain => {
                out.extend_from_slice(b"==> ");
                out.extend_from_slice(path.as_bytes());
                out.extend_from_slice(b" <==\n");
                out.extend_from_slice(body);
                out.extend_from_slice(newline);
            }
        }
    }
}

impl FromStr for Format {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name.to_ascii_lowercase().as_str() {
            "xml" => Ok(Self::Xml),
            "markdown" | "md" => Ok(Self::Markdown),
            "plain" | "text" => Ok(Self::Plain),
            _ => Err(format!(
                "unknown format `{name}`; known: plain, markdown, xml"
            )),
        }
    }
}

/// The XML element name for one file: `file`, or `file1`, `file2` and so
/// on when the body itself holds the closing tag, so that only the real
/// end of the file closes the element.
#[derive(Clone, Copy, Debug)]
struct Tag(usize);

impl Tag {
    fn unused_in(body: &[u8]) -> Self {
        let mut closing = Vec::new();
        for n in 0..=body.len() {
            closing.clear();
            closing.extend_from_slice(b"</");
            Self(n).write(&mut closing);
            closing.push(b'>');
            if memchr::memmem::find(body, &closing).is_none() {
                return Self(n);
            }
        }
        Self(body.len() + 1)
    }

    fn write(self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"file");
        if self.0 > 0 {
            push_decimal(out, u64::try_from(self.0).unwrap_or(u64::MAX));
        }
    }
}

fn escape_attribute(text: &str, out: &mut Vec<u8>) {
    for &b in text.as_bytes() {
        match b {
            b'&' => out.extend_from_slice(b"&amp;"),
            b'"' => out.extend_from_slice(b"&quot;"),
            b'<' => out.extend_from_slice(b"&lt;"),
            b'>' => out.extend_from_slice(b"&gt;"),
            _ => out.push(b),
        }
    }
}

/// A fence longer than any backtick run in `body`, and at least three.
fn fence_len(body: &[u8]) -> usize {
    let longest = body
        .split(|&b| b != b'`')
        .map(<[u8]>::len)
        .max()
        .unwrap_or(0);
    longest.max(2) + 1
}
