use crate::syntax::{CompiledRule, RegexSyntaxModule, SyntaxRegistry, TokenKind};

struct LanguageSpec<'a> {
    id: &'a str,
    name: &'a str,
    extensions: &'a [&'a str],
    line_comments: &'a [&'a str],
    block_comment: Option<(&'a str, &'a str)>,
    rules: &'a [(&'a str, TokenKind)],
}

fn build_module(spec: LanguageSpec<'_>) -> RegexSyntaxModule {
    let rules = spec
        .rules
        .iter()
        .map(|(pattern, kind)| {
            CompiledRule::compile(pattern, *kind)
                .unwrap_or_else(|e| panic!("invalid builtin regex '{}' in {}: {}", pattern, spec.id, e))
        })
        .collect();

    RegexSyntaxModule {
        id: spec.id.to_owned(),
        name: spec.name.to_owned(),
        extensions: spec.extensions.iter().map(|s| (*s).to_owned()).collect(),
        line_comments: spec.line_comments.iter().map(|s| (*s).to_owned()).collect(),
        block_comment: spec
            .block_comment
            .map(|(open, close)| (open.to_owned(), close.to_owned())),
        rules,
        external_plugin: false,
    }
}

const DOUBLE_QUOTED_STR: &str = r#""(?:\\.|[^"\\])*""#;
const SINGLE_QUOTED_STR: &str = r#"'(?:\\.|[^'\\])*'"#;
const BACKTICK_STR: &str = r"`(?:\\.|[^`\\])*`";
const COMMON_NUMBER: &str = r"(?:0x[0-9a-fA-F_]+|0b[01_]+|0o[0-7_]+|\d[\d_]*(?:\.\d[\d_]*)?(?:[eE][+-]?\d+)?)\b";

pub fn register_builtin_syntaxes(registry: &mut SyntaxRegistry) {
    registry.register_module(Box::new(RegexSyntaxModule::plain_text()));

    // 1. Rust
    registry.register_module(Box::new(build_module(LanguageSpec {
        id: "rust",
        name: "Rust",
        extensions: &["rs"],
        line_comments: &["//"],
        block_comment: Some(("/*", "*/")),
        rules: &[
            (r##"r#*"[^"]*"#*"##, TokenKind::String),
            (DOUBLE_QUOTED_STR, TokenKind::String),
            (r"'(?:\\.|[^'\\])'", TokenKind::String),
            (r"#[!]?\[[^\]]*\]", TokenKind::Attribute),
            (r"'[a-zA-Z_][a-zA-Z0-9_]*\b", TokenKind::Attribute),
            (
                r"(?:as|async|await|break|const|continue|crate|dyn|else|enum|extern|fn|for|if|impl|in|let|loop|match|mod|move|mut|pub|ref|return|self|Self|static|struct|super|trait|type|unsafe|use|where|while)\b",
                TokenKind::Keyword,
            ),
            (r"(?:true|false|Some|None|Ok|Err)\b", TokenKind::Constant),
            (
                r"(?:bool|char|str|u8|u16|u32|u64|u128|usize|i8|i16|i32|i64|i128|isize|f32|f64|String|Vec|Option|Result|Box|Arc|Rc|[A-Z][a-zA-Z0-9_]*)\b",
                TokenKind::TypeName,
            ),
            (r"[a-zA-Z_][a-zA-Z0-9_]*!", TokenKind::Function),
            (COMMON_NUMBER, TokenKind::Number),
            (r"(?:->|=>|::|[+\-*/%=!&|<>?]+)", TokenKind::Operator),
        ],
    })));

    // 2. Python
    registry.register_module(Box::new(build_module(LanguageSpec {
        id: "python",
        name: "Python",
        extensions: &["py", "pyw", "pyi"],
        line_comments: &["#"],
        block_comment: Some(("\"\"\"", "\"\"\"")),
        rules: &[
            (r#"[fFrRbBuU]{0,2}"(?:\\.|[^"\\])*""#, TokenKind::String),
            (r"[fFrRbBuU]{0,2}'(?:\\.|[^'\\])*'", TokenKind::String),
            (r"@[a-zA-Z_][a-zA-Z0-9_.]*", TokenKind::Attribute),
            (
                r"(?:and|as|assert|async|await|break|class|continue|def|del|elif|else|except|finally|for|from|global|if|import|in|is|lambda|nonlocal|not|or|pass|raise|return|try|while|with|yield|match|case)\b",
                TokenKind::Keyword,
            ),
            (r"(?:True|False|None|self|cls)\b", TokenKind::Constant),
            (
                r"(?:int|float|str|bool|list|dict|set|tuple|bytes|object|[A-Z][a-zA-Z0-9_]*)\b",
                TokenKind::TypeName,
            ),
            (COMMON_NUMBER, TokenKind::Number),
            (r"(?:->|:=|[+\-*/%=!&|<>@]+)", TokenKind::Operator),
        ],
    })));

    // 3. JavaScript / TypeScript
    registry.register_module(Box::new(build_module(LanguageSpec {
        id: "typescript",
        name: "JavaScript / TypeScript",
        extensions: &["js", "jsx", "mjs", "cjs", "ts", "tsx"],
        line_comments: &["//"],
        block_comment: Some(("/*", "*/")),
        rules: &[
            (DOUBLE_QUOTED_STR, TokenKind::String),
            (SINGLE_QUOTED_STR, TokenKind::String),
            (BACKTICK_STR, TokenKind::String),
            (r"@[a-zA-Z_$][a-zA-Z0-9_$]*", TokenKind::Attribute),
            (
                r"(?:async|await|break|case|catch|class|const|continue|debugger|default|delete|do|else|enum|export|extends|finally|for|from|function|get|if|implements|import|in|instanceof|interface|let|namespace|new|of|package|private|protected|public|readonly|return|set|static|super|switch|throw|try|type|typeof|var|void|while|with|yield)\b",
                TokenKind::Keyword,
            ),
            (
                r"(?:true|false|null|undefined|NaN|Infinity|this)\b",
                TokenKind::Constant,
            ),
            (
                r"(?:string|number|boolean|any|unknown|never|symbol|bigint|Promise|Array|Record|Map|Set|[A-Z][a-zA-Z0-9_]*)\b",
                TokenKind::TypeName,
            ),
            (COMMON_NUMBER, TokenKind::Number),
            (r"(?:=>|\?\?|\?\.|\.\.\.|[+\-*/%=!&|<>?:]+)", TokenKind::Operator),
        ],
    })));

    // 4. JSON
    registry.register_module(Box::new(build_module(LanguageSpec {
        id: "json",
        name: "JSON",
        extensions: &["json", "jsonc", "jsonl"],
        line_comments: &["//"],
        block_comment: Some(("/*", "*/")),
        rules: &[
            (r#""(?:\\.|[^"\\])*"\s*:"#, TokenKind::Attribute),
            (DOUBLE_QUOTED_STR, TokenKind::String),
            (r"(?:true|false|null)\b", TokenKind::Constant),
            (r"-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?\b", TokenKind::Number),
        ],
    })));

    // 5. TOML / INI
    registry.register_module(Box::new(build_module(LanguageSpec {
        id: "toml",
        name: "TOML / INI",
        extensions: &["toml", "ini", "cfg", "conf"],
        line_comments: &["#", ";"],
        block_comment: None,
        rules: &[
            (r"^\s*\[\[?[^\]]+\]\]?", TokenKind::Heading),
            (r"^[a-zA-Z0-9_.-]+\s*=", TokenKind::Attribute),
            (DOUBLE_QUOTED_STR, TokenKind::String),
            (SINGLE_QUOTED_STR, TokenKind::String),
            (r"(?:true|false)\b", TokenKind::Constant),
            (COMMON_NUMBER, TokenKind::Number),
        ],
    })));

    // 6. YAML
    registry.register_module(Box::new(build_module(LanguageSpec {
        id: "yaml",
        name: "YAML",
        extensions: &["yaml", "yml"],
        line_comments: &["#"],
        block_comment: None,
        rules: &[
            (r"^\s*[-a-zA-Z0-9_./]+\s*:", TokenKind::Attribute),
            (DOUBLE_QUOTED_STR, TokenKind::String),
            (SINGLE_QUOTED_STR, TokenKind::String),
            (r"(?:true|false|null|yes|no|on|off)\b", TokenKind::Constant),
            (COMMON_NUMBER, TokenKind::Number),
            (r"[:|>*-]", TokenKind::Operator),
        ],
    })));

    // 7. Markdown
    registry.register_module(Box::new(build_module(LanguageSpec {
        id: "markdown",
        name: "Markdown",
        extensions: &["md", "markdown", "mdx"],
        line_comments: &[],
        block_comment: Some(("<!--", "-->")),
        rules: &[
            (r"^#{1,6}\s+.*$", TokenKind::Heading),
            (r"^```.*$", TokenKind::Attribute),
            (BACKTICK_STR, TokenKind::String),
            (r"\*\*[^*]+\*\*|__[^_]+__", TokenKind::Keyword),
            (r"\[[^\]]+\]\([^)]+\)", TokenKind::Function),
            (r"^\s*(?:[-*+]|\d+\.)\s", TokenKind::Operator),
            (r"^\s*>.*$", TokenKind::Comment),
        ],
    })));

    // 8. HTML / XML
    registry.register_module(Box::new(build_module(LanguageSpec {
        id: "html",
        name: "HTML / XML",
        extensions: &["html", "htm", "xml", "svg", "xhtml"],
        line_comments: &[],
        block_comment: Some(("<!--", "-->")),
        rules: &[
            (r"<!DOCTYPE[^>]*>", TokenKind::Attribute),
            (r"</?[a-zA-Z0-9_:-]+", TokenKind::Keyword),
            (r"/?>", TokenKind::Keyword),
            (r"[a-zA-Z_:][a-zA-Z0-9_.:-]*\s*=", TokenKind::Attribute),
            (DOUBLE_QUOTED_STR, TokenKind::String),
            (SINGLE_QUOTED_STR, TokenKind::String),
            (r"&[a-zA-Z0-9#]+;", TokenKind::Constant),
        ],
    })));

    // 9. CSS
    registry.register_module(Box::new(build_module(LanguageSpec {
        id: "css",
        name: "CSS",
        extensions: &["css", "scss"],
        line_comments: &["//"],
        block_comment: Some(("/*", "*/")),
        rules: &[
            (r"@[a-zA-Z-]+", TokenKind::Keyword),
            (DOUBLE_QUOTED_STR, TokenKind::String),
            (SINGLE_QUOTED_STR, TokenKind::String),
            (r"#[0-9a-fA-F]{3,8}\b", TokenKind::Constant),
            (r"--[a-zA-Z0-9_-]+", TokenKind::Attribute),
            (r"[a-zA-Z-]+\s*:", TokenKind::Attribute),
            (r"\.[a-zA-Z_-][a-zA-Z0-9_-]*", TokenKind::TypeName),
            (r"-?\d+(?:\.\d+)?(?:px|rem|em|vh|vw|%|s|ms|deg)?", TokenKind::Number),
        ],
    })));

    // 10. C / C++
    registry.register_module(Box::new(build_module(LanguageSpec {
        id: "cpp",
        name: "C / C++",
        extensions: &["c", "h", "cpp", "hpp", "cc", "cxx", "hxx"],
        line_comments: &["//"],
        block_comment: Some(("/*", "*/")),
        rules: &[
            (r"^\s*#[a-zA-Z_]+.*", TokenKind::Attribute),
            (DOUBLE_QUOTED_STR, TokenKind::String),
            (SINGLE_QUOTED_STR, TokenKind::String),
            (
                r"(?:alignas|alignof|auto|break|case|catch|class|const|constexpr|consteval|continue|decltype|default|delete|do|else|enum|explicit|export|extern|for|friend|goto|if|inline|mutable|namespace|new|noexcept|operator|override|private|protected|public|register|reinterpret_cast|return|sizeof|static|static_assert|static_cast|struct|switch|template|this|throw|try|typedef|typeid|typename|union|using|virtual|volatile|while)\b",
                TokenKind::Keyword,
            ),
            (r"(?:true|false|nullptr|NULL)\b", TokenKind::Constant),
            (
                r"(?:void|bool|char|short|int|long|float|double|signed|unsigned|size_t|uint8_t|uint16_t|uint32_t|uint64_t|int32_t|int64_t|string|vector|[A-Z][a-zA-Z0-9_]*)\b",
                TokenKind::TypeName,
            ),
            (COMMON_NUMBER, TokenKind::Number),
            (r"(?:->|::|[+\-*/%=!&|<>~^]+)", TokenKind::Operator),
        ],
    })));

    // 11. SQL
    registry.register_module(Box::new(build_module(LanguageSpec {
        id: "sql",
        name: "SQL",
        extensions: &["sql"],
        line_comments: &["--"],
        block_comment: Some(("/*", "*/")),
        rules: &[
            (SINGLE_QUOTED_STR, TokenKind::String),
            (DOUBLE_QUOTED_STR, TokenKind::Attribute),
            (
                r"(?i)(?:select|from|where|insert|into|values|update|set|delete|create|alter|drop|table|view|index|join|inner|left|right|full|outer|on|group|by|order|asc|desc|having|limit|offset|union|all|distinct|as|and|or|not|in|exists|between|like|case|when|then|else|end|with|primary|key|foreign|references|begin|commit|rollback)\b",
                TokenKind::Keyword,
            ),
            (r"(?i)(?:null|true|false)\b", TokenKind::Constant),
            (
                r"(?i)(?:int|integer|bigint|smallint|text|varchar|char|boolean|bool|date|timestamp|numeric|decimal|float|double|json|jsonb|uuid)\b",
                TokenKind::TypeName,
            ),
            (COMMON_NUMBER, TokenKind::Number),
            (r"(?:<>|!=|<=|>=|::|[=<>+\-*/%])", TokenKind::Operator),
        ],
    })));

    // 12. Shell / PowerShell
    registry.register_module(Box::new(build_module(LanguageSpec {
        id: "shell",
        name: "Shell / PowerShell",
        extensions: &["sh", "bash", "zsh", "ps1", "psm1"],
        line_comments: &["#"],
        block_comment: Some(("<#", "#>")),
        rules: &[
            (DOUBLE_QUOTED_STR, TokenKind::String),
            (SINGLE_QUOTED_STR, TokenKind::String),
            (r"\$\{?[a-zA-Z_][a-zA-Z0-9_:]*\}?", TokenKind::Attribute),
            (
                r"(?:if|then|else|elif|fi|for|in|do|done|while|until|case|esac|function|return|local|export|foreach|param|begin|process|end|try|catch|finally|switch)\b",
                TokenKind::Keyword,
            ),
            (r"\b[A-Z][a-zA-Z]+-[A-Z][a-zA-Z0-9]+\b", TokenKind::Function),
            (r"(?:\$true|\$false|\$null|true|false)\b", TokenKind::Constant),
            (COMMON_NUMBER, TokenKind::Number),
            (r"(?:\|\||&&|\||>>?|<|[=+\-*/!])", TokenKind::Operator),
        ],
    })));
}
