//! Editor language IDs are also stored in sessions. Keep them independent of
//! translated labels, path extensions, and the names of parser crates.
use gpui_kit::component::highlighter::{GrammarConfig, LanguageRegistry};
use std::{path::Path, sync::Once};

macro_rules! languages {
    ($($id:literal => $label:literal [$($extension:literal),*]),* $(,)?) => {
        pub const LANGUAGES: &[&str] = &[$($id),*];

        pub fn display_name(language: &str) -> &'static str {
            match language {
                $($id => $label,)*
                _ => "纯文本",
            }
        }

        pub fn language(path: &Path) -> &'static str {
            let filename = path.file_name().and_then(|s| s.to_str()).unwrap_or_default();
            match filename.to_ascii_lowercase().as_str() {
                ".bashrc" | ".bash_profile" | ".zshrc" | ".profile" => return "bash",
                ".editorconfig" | ".gitconfig" | ".npmrc" | ".env" => return "ini",
                ".babelrc" | ".eslintrc" => return "json",
                _ => {}
            }
            let extension = path.extension().and_then(|s| s.to_str()).unwrap_or_default();
            match extension.to_ascii_lowercase().as_str() {
                $($($extension => $id,)*)*
                _ => "plain",
            }
        }
    };
}

languages! {
    "plain"      => "纯文本" [],
    "csv"        => "CSV" ["csv"],
    "tsv"        => "TSV" ["tsv", "tab"],
    "markdown"   => "Markdown" ["md", "markdown", "mdown", "mdx", "mkd"],
    "json"       => "JSON" ["json", "jsonc", "jsonl", "ipynb", "webmanifest"],
    "yaml"       => "YAML" ["yml", "yaml"],
    "toml"       => "TOML" ["toml"],
    "ini"        => "INI" ["ini", "cfg", "conf", "properties"],
    "xml"        => "XML" ["xml", "xsl", "xslt", "xsd", "xaml", "csproj", "resx", "plist", "ps1xml"],
    "svg"        => "SVG" ["svg"],
    "html"       => "HTML" ["html", "htm", "xhtml"],
    "css"        => "CSS" ["css"],
    "javascript" => "JavaScript" ["js", "jsx", "mjs", "cjs"],
    "typescript" => "TypeScript" ["ts", "mts", "cts"],
    "tsx"        => "TSX" ["tsx"],
    "rust"       => "Rust" ["rs"],
    "c"          => "C" ["c"],
    "cpp"        => "C++" ["cc", "cpp", "cxx", "h", "hh", "hpp", "hxx", "inl", "ipp"],
    "csharp"     => "C#" ["cs", "csx"],
    "python"     => "Python" ["py", "pyw", "pyi"],
    "go"         => "Go" ["go"],
    "java"       => "Java" ["java"],
    "lua"        => "Lua" ["lua"],
    "php"        => "PHP" ["php", "phtml", "php3", "php4", "php5"],
    "dart"       => "Dart" ["dart"],
    "sql"        => "SQL" ["sql"],
    "bash"       => "Shell" ["sh", "bash", "zsh", "ksh"],
    "powershell" => "PowerShell" ["ps1", "psm1", "psd1"],
    "bat"        => "批处理" ["cmd", "bat"],
    "reg"        => "注册表" ["reg"],
}

/// GPUI extracts structural folds from multi-line named Tree-sitter nodes.
/// Plain text and unknown language IDs have no parser and never fold by syntax.
pub fn supports_folding(language: &str) -> bool {
    language != "plain" && !crate::csv_view::is_csv(language) && LANGUAGES.contains(&language)
}

const INI: &str = r#"
    (comment) @comment
    (section_name (text) @type)
    ["[" "]"] @punctuation.bracket
    "=" @operator
    (setting_name) @property
    ((setting_value) @boolean (#match? @boolean "(?i)^(true|false|yes|no|on|off)$"))
    ((setting_value) @number (#match? @number "^-?[0-9]+([.][0-9]+)?$"))
    (setting_value) @string
"#;

// .reg files have INI-like sections. Treat the REGEDIT header, default
// value, removals and typed values separately. This is source highlighting
// only: the editor never interprets the document as a registry operation.
const REG: &str = r#"
    (ERROR (setting_name) @keyword)
    (comment) @comment
    (section_name (text) @type)
    ["[" "]"] @punctuation.bracket
    "=" @operator
    ((setting_name) @constant (#eq? @constant "@"))
    (setting_name) @property
    ((setting_value) @number (#match? @number "(?i)^(dword:|hex)"))
    ((setting_value) @operator (#eq? @operator "-"))
    (setting_value) @string
"#;

pub fn register() {
    static REGISTER: Once = Once::new();
    REGISTER.call_once(|| {
        let registry = LanguageRegistry::singleton();
        // Register only grammars and query sources. EditorState instantiates
        // and incrementally updates the selected parser when a tab is shown.
        for (name, grammar, query) in [
            ("ini", tree_sitter_ini::LANGUAGE, INI),
            ("reg", tree_sitter_ini::LANGUAGE, REG),
            (
                "xml",
                tree_sitter_xml::LANGUAGE_XML,
                tree_sitter_xml::XML_HIGHLIGHT_QUERY,
            ),
            (
                "dart",
                tree_sitter_dart::LANGUAGE,
                tree_sitter_dart::HIGHLIGHTS_QUERY,
            ),
            (
                "powershell",
                tree_sitter_powershell::LANGUAGE,
                tree_sitter_powershell::HIGHLIGHTS_QUERY,
            ),
            (
                "bat",
                tree_sitter_batch::LANGUAGE,
                tree_sitter_batch::HIGHLIGHTS_QUERY,
            ),
        ] {
            let config = GrammarConfig::new(name, grammar.into(), vec![], query, "", "");
            registry.register(name, &config);
        }
        for (alias, language) in [
            ("svg", "xml"),
            ("cmd", "bat"),
            ("ps1", "powershell"),
            ("pwsh", "powershell"),
        ] {
            if let Some(config) = registry.language(language) {
                registry.register(alias, &config);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{
        HighlightStyle,
        component::highlighter::{HighlightTheme, SyntaxHighlighter},
    };

    const SAMPLES: &[(&str, &str, &str)] = &[
        ("md", "markdown", "# 总览\n\n这一段有 **粗体**。\n"),
        ("json", "json", "{\n  \"text\": \"示例\"\n}\n"),
        ("yml", "yaml", "user:\n  name: Ada\n  score: 42\n"),
        ("toml", "toml", "[ui]\nname = \"Ada\"\nscore = 42\n"),
        ("ini", "ini", "[Window]\nWidth=1200\nEnabled=true\n"),
        ("xml", "xml", "<menu>\n  <item lang=\"zh\"/>\n</menu>\n"),
        (
            "svg",
            "svg",
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\">\n  <circle cx=\"12\" cy=\"12\" r=\"8\"/>\n</svg>\n",
        ),
        ("html", "html", "<div>\n  <p>内容</p>\n</div>\n"),
        ("css", "css", ".name {\n  color: red;\n}\n"),
        ("js", "javascript", "function f() {\n  return true;\n}\n"),
        (
            "ts",
            "typescript",
            "function f(): number {\n  return 1;\n}\n",
        ),
        (
            "tsx",
            "tsx",
            "function App() {\n  return <span>内容</span>;\n}\n",
        ),
        ("rs", "rust", "fn main() {\n  let n = 1;\n}\n"),
        ("c", "c", "int main(void) {\n  return 0;\n}\n"),
        ("cpp", "cpp", "class A {\n  int n = 1;\n};\n"),
        ("cs", "csharp", "class A {\n  private int n = 1;\n}\n"),
        (
            "py",
            "python",
            "def f():\n    value = 1\n    return value\n",
        ),
        ("go", "go", "package main\nfunc f() int {\n  return 3\n}\n"),
        ("java", "java", "class App {\n  private int n = 1;\n}\n"),
        ("lua", "lua", "function f()\n  return 42\nend\n"),
        ("php", "php", "<?php\nfunction f() {\n  return true;\n}\n"),
        ("dart", "dart", "void main() {\n  print(42);\n}\n"),
        ("sql", "sql", "SELECT name\nFROM notes\nWHERE id = 1;\n"),
        ("sh", "bash", "if true; then\n  echo '测试'\nfi\n"),
        (
            "ps1",
            "powershell",
            "function Hello {\n  Write-Host '测试'\n}\n",
        ),
        (
            "cmd",
            "bat",
            "@echo off\nif exist a.txt (\n  echo Found\n)\n",
        ),
        (
            "reg",
            "reg",
            "Windows Registry Editor Version 5.00\n\n[HKEY_CURRENT_USER\\Example]\n\"Answer\"=dword:0000002a\n@=\"示例\"\n",
        ),
    ];

    #[test]
    fn every_language_has_styled_text_and_a_multiline_syntax_node() {
        register();
        register();
        let theme = HighlightTheme::default_light();
        assert_eq!(
            SAMPLES.len(),
            LANGUAGES.iter().filter(|id| supports_folding(id)).count()
        );
        for &(extension, id, source) in SAMPLES {
            assert_eq!(
                language(Path::new(&format!("笔记.{}", extension.to_uppercase()))),
                id
            );
            assert!(supports_folding(id));
            assert_ne!(display_name(id), display_name("plain"));
            let mut syntax = SyntaxHighlighter::new(id);
            let rope = source.into();
            assert!(syntax.update(None, &rope, None), "{id}");
            let tree = syntax
                .tree()
                .unwrap_or_else(|| panic!("{id} has no parser"));
            let root = tree.root_node();
            let mut cursor = root.walk();
            assert!(
                root.named_children(&mut cursor)
                    .any(|n| n.end_position().row >= n.start_position().row + 2),
                "{id} has no multi-line fold candidate: {}",
                root.to_sexp()
            );
            let styles = syntax.styles(&(0..source.len()), theme.as_ref());
            assert!(
                styles
                    .iter()
                    .any(|(range, style)| !range.is_empty() && style != &HighlightStyle::default()),
                "{id} produced no colors"
            );
        }
    }

    #[test]
    fn ordinary_notes_never_parse() {
        register();
        for path in ["note", "我的日记.txt", "未知.xyz"] {
            assert_eq!(language(Path::new(path)), "plain");
        }
        assert!(!supports_folding("plain"));
        assert!(!supports_folding("unregistered"));
        assert_eq!(language(Path::new(".bashrc")), "bash");
        assert_eq!(language(Path::new(".editorconfig")), "ini");
        let mut syntax = SyntaxHighlighter::new("plain");
        syntax.update(None, &"# 普通文本".into(), None);
        assert!(syntax.tree().is_none());
    }

    #[gpui_kit::test]
    fn editor_exposes_folds_for_every_language(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{
            AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window,
            component::input::{Editor, EditorState},
            div, px, size,
            test::TestWindowExt,
        };
        struct Fixture(Entity<EditorState>);
        impl Render for Fixture {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(Editor::new(&self.0))
            }
        }
        cx.update(gpui_kit::init);
        register();
        let mut editor = None;
        let window = cx.open_window(size(px(750.), px(440.)), |w, app| {
            let input = app.new(|cx| EditorState::new(w, cx).language("plain").folding(true));
            editor = Some(input.clone());
            Fixture(input)
        });
        let editor = editor.unwrap();
        for &(_, id, source) in SAMPLES {
            cx.update_window(window.into(), |_, w, app| {
                editor.update(app, |input, cx| {
                    input.set_highlighter(id, cx);
                    input.set_value(source, w, cx);
                });
                w.render_frame(app);
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(window.into(), |_, w, app| {
                w.render_frame(app);
                assert!(
                    !editor.read(app).fold_candidates().is_empty(),
                    "{id} has no fold candidates"
                );
            })
            .unwrap();
        }
    }
}
