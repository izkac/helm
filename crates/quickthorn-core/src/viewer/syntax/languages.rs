//! Data-driven language definitions for the window-local syntax scanner.

use super::detect::LanguageId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScanMode {
    Code,
    KeyValue,
    Markup,
    Diff,
    Log,
    Markdown,
    Ignore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CommentStyle {
    None,
    SlashSlash,
    SlashBoth,
    CssSlashBoth,
    Hash,
    HashStrict,
    SemicolonOrHash,
    DoubleDash,
    HtmlBlock,
    BatchRem,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct LanguageSpec {
    pub mode: ScanMode,
    pub comments: CommentStyle,
    pub single_quote: bool,
    pub backtick: bool,
    pub key_before_colon: bool,
    pub key_before_equals: bool,
    pub case_insensitive_kw: bool,
    pub keywords: &'static [&'static str],
    pub types: &'static [&'static str],
}

const EMPTY: &[&str] = &[];

const BOOL_NULL: &[&str] = &["true", "false", "null"];
const YAML_KW: &[&str] = &["true", "false", "null", "yes", "no", "on", "off"];
const KV_KW: &[&str] = &["true", "false", "yes", "no", "on", "off", "null", "export"];

const RUST_KW: &[&str] = &[
    "fn", "let", "mut", "pub", "struct", "enum", "impl", "use", "mod", "const", "if", "else",
    "match", "return", "self", "crate", "async", "await", "for", "while", "loop", "in", "ref",
    "type", "where", "trait", "static", "move", "unsafe", "extern", "true", "false", "as", "break",
    "continue",
];
const RUST_TYPES: &[&str] = &[
    "Self", "String", "Vec", "Option", "Result", "Box", "Arc", "Rc", "u8", "u16", "u32", "u64",
    "usize", "i8", "i16", "i32", "i64", "isize", "f32", "f64", "bool", "str", "char",
];

const PYTHON_KW: &[&str] = &[
    "def", "class", "return", "import", "from", "as", "if", "elif", "else", "for", "while", "with",
    "try", "except", "finally", "yield", "lambda", "pass", "raise", "True", "False", "None", "and",
    "or", "not", "in", "is", "async", "await", "break", "continue",
];
const PYTHON_TYPES: &[&str] = &[
    "int", "str", "float", "bool", "list", "dict", "set", "tuple",
];

const JS_KW: &[&str] = &[
    "function",
    "const",
    "let",
    "var",
    "return",
    "class",
    "if",
    "else",
    "for",
    "while",
    "switch",
    "case",
    "break",
    "continue",
    "import",
    "export",
    "from",
    "async",
    "await",
    "new",
    "typeof",
    "instanceof",
    "try",
    "catch",
    "finally",
    "throw",
    "default",
    "true",
    "false",
    "null",
    "undefined",
];
const TS_KW: &[&str] = &[
    "function",
    "const",
    "let",
    "var",
    "return",
    "class",
    "if",
    "else",
    "for",
    "while",
    "switch",
    "case",
    "break",
    "continue",
    "import",
    "export",
    "from",
    "async",
    "await",
    "new",
    "typeof",
    "instanceof",
    "try",
    "catch",
    "finally",
    "throw",
    "default",
    "interface",
    "type",
    "enum",
    "readonly",
    "extends",
    "implements",
    "as",
    "keyof",
    "true",
    "false",
    "null",
    "undefined",
];
const TS_TYPES: &[&str] = &[
    "string", "number", "boolean", "void", "never", "unknown", "any", "Promise", "Record", "Array",
];

const C_KW: &[&str] = &[
    "int", "char", "float", "double", "void", "if", "else", "for", "while", "do", "switch", "case",
    "break", "continue", "return", "struct", "typedef", "static", "const", "sizeof", "enum",
    "union", "extern", "unsigned", "signed", "long", "short",
];
const CPP_KW: &[&str] = &[
    "int",
    "char",
    "float",
    "double",
    "void",
    "if",
    "else",
    "for",
    "while",
    "do",
    "switch",
    "case",
    "break",
    "continue",
    "return",
    "struct",
    "typedef",
    "static",
    "const",
    "sizeof",
    "enum",
    "union",
    "extern",
    "unsigned",
    "signed",
    "long",
    "short",
    "class",
    "public",
    "private",
    "protected",
    "namespace",
    "template",
    "new",
    "delete",
    "virtual",
    "using",
    "try",
    "catch",
    "throw",
    "this",
    "nullptr",
    "auto",
    "bool",
    "true",
    "false",
];
const GO_KW: &[&str] = &[
    "func",
    "package",
    "import",
    "var",
    "const",
    "type",
    "struct",
    "interface",
    "if",
    "else",
    "for",
    "range",
    "return",
    "go",
    "chan",
    "select",
    "switch",
    "case",
    "break",
    "continue",
    "defer",
    "map",
    "true",
    "false",
    "nil",
];
const GO_TYPES: &[&str] = &["string", "int", "int64", "uint64", "bool", "byte", "error"];

const JAVA_KW: &[&str] = &[
    "public",
    "private",
    "protected",
    "class",
    "interface",
    "extends",
    "implements",
    "static",
    "final",
    "void",
    "new",
    "return",
    "if",
    "else",
    "for",
    "while",
    "do",
    "switch",
    "case",
    "break",
    "continue",
    "import",
    "package",
    "try",
    "catch",
    "finally",
    "throw",
    "throws",
    "this",
    "super",
    "true",
    "false",
    "null",
];
const CSHARP_KW: &[&str] = &[
    "public",
    "private",
    "protected",
    "internal",
    "class",
    "struct",
    "record",
    "interface",
    "namespace",
    "using",
    "static",
    "readonly",
    "async",
    "await",
    "var",
    "void",
    "new",
    "return",
    "if",
    "else",
    "for",
    "foreach",
    "while",
    "switch",
    "case",
    "break",
    "continue",
    "try",
    "catch",
    "finally",
    "throw",
    "true",
    "false",
    "null",
];
const KOTLIN_KW: &[&str] = &[
    "fun",
    "val",
    "var",
    "class",
    "data",
    "object",
    "interface",
    "package",
    "import",
    "if",
    "else",
    "when",
    "for",
    "while",
    "return",
    "try",
    "catch",
    "finally",
    "throw",
    "suspend",
    "override",
    "private",
    "public",
    "true",
    "false",
    "null",
];
const SWIFT_KW: &[&str] = &[
    "func",
    "let",
    "var",
    "struct",
    "class",
    "enum",
    "protocol",
    "extension",
    "import",
    "if",
    "else",
    "guard",
    "switch",
    "case",
    "for",
    "while",
    "return",
    "async",
    "await",
    "throws",
    "try",
    "catch",
    "true",
    "false",
    "nil",
];
const RUBY_KW: &[&str] = &[
    "def", "end", "class", "module", "if", "elsif", "else", "unless", "while", "until", "for",
    "do", "begin", "rescue", "ensure", "return", "yield", "require", "true", "false", "nil",
    "self",
];
const PERL_KW: &[&str] = &[
    "sub", "my", "our", "local", "use", "require", "package", "if", "elsif", "else", "unless",
    "while", "until", "for", "foreach", "return", "last", "next", "die", "warn", "print", "say",
];
const PHP_KW: &[&str] = &[
    "function",
    "class",
    "interface",
    "trait",
    "namespace",
    "use",
    "public",
    "private",
    "protected",
    "static",
    "return",
    "if",
    "elseif",
    "else",
    "for",
    "foreach",
    "while",
    "switch",
    "case",
    "try",
    "catch",
    "throw",
    "new",
    "echo",
    "true",
    "false",
    "null",
];
const LUA_KW: &[&str] = &[
    "function", "local", "end", "if", "then", "elseif", "else", "for", "in", "while", "do",
    "repeat", "until", "return", "break", "and", "or", "not", "true", "false", "nil",
];
const ZIG_KW: &[&str] = &[
    "fn",
    "const",
    "var",
    "pub",
    "struct",
    "enum",
    "union",
    "error",
    "if",
    "else",
    "switch",
    "while",
    "for",
    "return",
    "try",
    "catch",
    "defer",
    "comptime",
    "true",
    "false",
    "null",
    "undefined",
];
const SQL_KW: &[&str] = &[
    "select",
    "from",
    "where",
    "insert",
    "into",
    "values",
    "update",
    "set",
    "delete",
    "create",
    "table",
    "drop",
    "alter",
    "join",
    "inner",
    "left",
    "right",
    "outer",
    "on",
    "group",
    "by",
    "order",
    "having",
    "limit",
    "and",
    "or",
    "not",
    "null",
    "as",
    "distinct",
    "primary",
    "key",
    "foreign",
    "references",
];
const GRAPHQL_KW: &[&str] = &[
    "query",
    "mutation",
    "subscription",
    "fragment",
    "type",
    "input",
    "enum",
    "interface",
    "union",
    "scalar",
    "schema",
    "implements",
    "on",
    "true",
    "false",
    "null",
];
const PROTO_KW: &[&str] = &[
    "syntax", "package", "import", "option", "message", "enum", "service", "rpc", "returns",
    "repeated", "optional", "oneof", "map", "reserved", "true", "false",
];
const SHELL_KW: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "in", "do", "done", "while", "case", "esac",
    "function", "return", "local", "export", "echo", "exit", "set", "unset", "true", "false",
];
const POWERSHELL_KW: &[&str] = &[
    "function", "param", "if", "elseif", "else", "for", "foreach", "while", "switch", "return",
    "try", "catch", "finally", "throw", "begin", "process", "end", "true", "false",
];
const BATCH_KW: &[&str] = &[
    "echo", "set", "if", "else", "for", "in", "do", "goto", "call", "exit", "exist", "not", "off",
    "on",
];
const DOCKERFILE_KW: &[&str] = &[
    "from",
    "run",
    "cmd",
    "label",
    "expose",
    "env",
    "add",
    "copy",
    "entrypoint",
    "volume",
    "user",
    "workdir",
    "arg",
    "healthcheck",
    "shell",
    "as",
];
const MAKEFILE_KW: &[&str] = &[
    "ifeq", "ifneq", "ifdef", "ifndef", "else", "endif", "include", "export", "override", "define",
    "endef",
];
const CMAKE_KW: &[&str] = &[
    "cmake_minimum_required",
    "project",
    "add_executable",
    "add_library",
    "target_link_libraries",
    "set",
    "option",
    "find_package",
    "if",
    "elseif",
    "else",
    "endif",
    "foreach",
    "endforeach",
    "function",
    "endfunction",
];
const HCL_KW: &[&str] = &[
    "resource",
    "data",
    "variable",
    "output",
    "locals",
    "module",
    "provider",
    "terraform",
    "for",
    "in",
    "if",
    "true",
    "false",
    "null",
];
const NIX_KW: &[&str] = &[
    "let", "in", "with", "rec", "inherit", "if", "then", "else", "import", "true", "false", "null",
];
const CSS_KW: &[&str] = &[
    "important",
    "media",
    "keyframes",
    "import",
    "layer",
    "supports",
    "from",
    "to",
];

const fn code_spec(
    comments: CommentStyle,
    single_quote: bool,
    backtick: bool,
    keywords: &'static [&'static str],
    types: &'static [&'static str],
) -> LanguageSpec {
    LanguageSpec {
        mode: ScanMode::Code,
        comments,
        single_quote,
        backtick,
        key_before_colon: false,
        key_before_equals: false,
        case_insensitive_kw: false,
        keywords,
        types,
    }
}

pub(super) fn spec_for(lang: LanguageId) -> &'static LanguageSpec {
    match lang {
        LanguageId::Dotenv => &SPEC_DOTENV,
        LanguageId::Ini => &SPEC_INI,
        LanguageId::Properties => &SPEC_PROPERTIES,
        LanguageId::Toml => &SPEC_TOML,
        LanguageId::Yaml => &SPEC_YAML,
        LanguageId::Json => &SPEC_JSON,
        LanguageId::Jsonc => &SPEC_JSONC,
        LanguageId::Markdown => &SPEC_MARKDOWN,
        LanguageId::Xml | LanguageId::Html => &SPEC_MARKUP,
        LanguageId::Css => &SPEC_CSS,
        LanguageId::Csv => &SPEC_CSV,
        LanguageId::Rust => &SPEC_RUST,
        LanguageId::Python => &SPEC_PYTHON,
        LanguageId::JavaScript => &SPEC_JS,
        LanguageId::TypeScript => &SPEC_TS,
        LanguageId::Go => &SPEC_GO,
        LanguageId::C => &SPEC_C,
        LanguageId::Cpp => &SPEC_CPP,
        LanguageId::CSharp => &SPEC_CSHARP,
        LanguageId::Java => &SPEC_JAVA,
        LanguageId::Kotlin => &SPEC_KOTLIN,
        LanguageId::Swift => &SPEC_SWIFT,
        LanguageId::Ruby => &SPEC_RUBY,
        LanguageId::Perl => &SPEC_PERL,
        LanguageId::Php => &SPEC_PHP,
        LanguageId::Lua => &SPEC_LUA,
        LanguageId::Zig => &SPEC_ZIG,
        LanguageId::Sql => &SPEC_SQL,
        LanguageId::GraphQl => &SPEC_GRAPHQL,
        LanguageId::Proto => &SPEC_PROTO,
        LanguageId::Shell => &SPEC_SHELL,
        LanguageId::PowerShell => &SPEC_POWERSHELL,
        LanguageId::Batch => &SPEC_BATCH,
        LanguageId::Dockerfile => &SPEC_DOCKERFILE,
        LanguageId::Makefile => &SPEC_MAKEFILE,
        LanguageId::Cmake => &SPEC_CMAKE,
        LanguageId::Hcl => &SPEC_HCL,
        LanguageId::Nix => &SPEC_NIX,
        LanguageId::Ignore => &SPEC_IGNORE,
        LanguageId::Diff => &SPEC_DIFF,
        LanguageId::Log => &SPEC_LOG,
    }
}

static SPEC_DOTENV: LanguageSpec = LanguageSpec {
    mode: ScanMode::KeyValue,
    comments: CommentStyle::HashStrict,
    single_quote: true,
    backtick: true,
    key_before_colon: false,
    key_before_equals: true,
    case_insensitive_kw: false,
    keywords: KV_KW,
    types: EMPTY,
};
static SPEC_INI: LanguageSpec = LanguageSpec {
    mode: ScanMode::KeyValue,
    comments: CommentStyle::SemicolonOrHash,
    single_quote: true,
    backtick: false,
    key_before_colon: true,
    key_before_equals: true,
    case_insensitive_kw: false,
    keywords: KV_KW,
    types: EMPTY,
};
static SPEC_PROPERTIES: LanguageSpec = LanguageSpec {
    mode: ScanMode::KeyValue,
    comments: CommentStyle::HashStrict,
    single_quote: false,
    backtick: false,
    key_before_colon: true,
    key_before_equals: true,
    case_insensitive_kw: false,
    keywords: KV_KW,
    types: EMPTY,
};
static SPEC_TOML: LanguageSpec = LanguageSpec {
    mode: ScanMode::KeyValue,
    comments: CommentStyle::HashStrict,
    single_quote: true,
    backtick: false,
    key_before_colon: false,
    key_before_equals: true,
    case_insensitive_kw: false,
    keywords: &["true", "false"],
    types: EMPTY,
};
static SPEC_YAML: LanguageSpec = LanguageSpec {
    mode: ScanMode::Code,
    comments: CommentStyle::HashStrict,
    single_quote: true,
    backtick: false,
    key_before_colon: true,
    key_before_equals: false,
    case_insensitive_kw: false,
    keywords: YAML_KW,
    types: EMPTY,
};
static SPEC_JSON: LanguageSpec = LanguageSpec {
    mode: ScanMode::Code,
    comments: CommentStyle::None,
    single_quote: false,
    backtick: false,
    key_before_colon: true,
    key_before_equals: false,
    case_insensitive_kw: false,
    keywords: BOOL_NULL,
    types: EMPTY,
};
static SPEC_JSONC: LanguageSpec = LanguageSpec {
    mode: ScanMode::Code,
    comments: CommentStyle::SlashBoth,
    single_quote: true,
    backtick: false,
    key_before_colon: true,
    key_before_equals: false,
    case_insensitive_kw: false,
    keywords: BOOL_NULL,
    types: EMPTY,
};
static SPEC_MARKDOWN: LanguageSpec = LanguageSpec {
    mode: ScanMode::Markdown,
    comments: CommentStyle::None,
    single_quote: false,
    backtick: true,
    key_before_colon: false,
    key_before_equals: false,
    case_insensitive_kw: false,
    keywords: EMPTY,
    types: EMPTY,
};
static SPEC_MARKUP: LanguageSpec = LanguageSpec {
    mode: ScanMode::Markup,
    comments: CommentStyle::HtmlBlock,
    single_quote: true,
    backtick: false,
    key_before_colon: false,
    key_before_equals: true,
    case_insensitive_kw: false,
    keywords: EMPTY,
    types: EMPTY,
};
static SPEC_CSS: LanguageSpec = LanguageSpec {
    mode: ScanMode::Code,
    comments: CommentStyle::CssSlashBoth,
    single_quote: true,
    backtick: false,
    key_before_colon: true,
    key_before_equals: false,
    case_insensitive_kw: false,
    keywords: CSS_KW,
    types: EMPTY,
};
static SPEC_CSV: LanguageSpec = code_spec(CommentStyle::None, false, false, BOOL_NULL, EMPTY);
static SPEC_RUST: LanguageSpec =
    code_spec(CommentStyle::SlashBoth, false, false, RUST_KW, RUST_TYPES);
static SPEC_PYTHON: LanguageSpec =
    code_spec(CommentStyle::Hash, true, false, PYTHON_KW, PYTHON_TYPES);
static SPEC_JS: LanguageSpec = code_spec(CommentStyle::SlashBoth, true, true, JS_KW, EMPTY);
static SPEC_TS: LanguageSpec = code_spec(CommentStyle::SlashBoth, true, true, TS_KW, TS_TYPES);
static SPEC_GO: LanguageSpec = code_spec(CommentStyle::SlashBoth, false, true, GO_KW, GO_TYPES);
static SPEC_C: LanguageSpec = code_spec(CommentStyle::SlashBoth, false, false, C_KW, EMPTY);
static SPEC_CPP: LanguageSpec = code_spec(CommentStyle::SlashBoth, false, false, CPP_KW, EMPTY);
static SPEC_CSHARP: LanguageSpec =
    code_spec(CommentStyle::SlashBoth, false, false, CSHARP_KW, EMPTY);
static SPEC_JAVA: LanguageSpec = code_spec(CommentStyle::SlashBoth, false, false, JAVA_KW, EMPTY);
static SPEC_KOTLIN: LanguageSpec =
    code_spec(CommentStyle::SlashBoth, false, false, KOTLIN_KW, EMPTY);
static SPEC_SWIFT: LanguageSpec = code_spec(CommentStyle::SlashBoth, false, false, SWIFT_KW, EMPTY);
static SPEC_RUBY: LanguageSpec = code_spec(CommentStyle::Hash, true, false, RUBY_KW, EMPTY);
static SPEC_PERL: LanguageSpec = code_spec(CommentStyle::Hash, true, false, PERL_KW, EMPTY);
static SPEC_PHP: LanguageSpec = code_spec(CommentStyle::SlashBoth, true, false, PHP_KW, EMPTY);
static SPEC_LUA: LanguageSpec = code_spec(CommentStyle::DoubleDash, true, false, LUA_KW, EMPTY);
static SPEC_ZIG: LanguageSpec = code_spec(CommentStyle::SlashSlash, false, false, ZIG_KW, EMPTY);
static SPEC_SQL: LanguageSpec = LanguageSpec {
    case_insensitive_kw: true,
    ..code_spec(CommentStyle::DoubleDash, true, false, SQL_KW, EMPTY)
};
static SPEC_GRAPHQL: LanguageSpec = code_spec(CommentStyle::Hash, false, false, GRAPHQL_KW, EMPTY);
static SPEC_PROTO: LanguageSpec = code_spec(CommentStyle::SlashBoth, true, false, PROTO_KW, EMPTY);
static SPEC_SHELL: LanguageSpec = code_spec(CommentStyle::HashStrict, true, true, SHELL_KW, EMPTY);
static SPEC_POWERSHELL: LanguageSpec = LanguageSpec {
    case_insensitive_kw: true,
    ..code_spec(CommentStyle::HashStrict, true, false, POWERSHELL_KW, EMPTY)
};
static SPEC_BATCH: LanguageSpec = LanguageSpec {
    case_insensitive_kw: true,
    ..code_spec(CommentStyle::BatchRem, false, false, BATCH_KW, EMPTY)
};
static SPEC_DOCKERFILE: LanguageSpec = LanguageSpec {
    case_insensitive_kw: true,
    ..code_spec(CommentStyle::HashStrict, true, false, DOCKERFILE_KW, EMPTY)
};
static SPEC_MAKEFILE: LanguageSpec = LanguageSpec {
    key_before_colon: true,
    key_before_equals: true,
    ..code_spec(CommentStyle::HashStrict, true, false, MAKEFILE_KW, EMPTY)
};
static SPEC_CMAKE: LanguageSpec = LanguageSpec {
    case_insensitive_kw: true,
    ..code_spec(CommentStyle::HashStrict, false, false, CMAKE_KW, EMPTY)
};
static SPEC_HCL: LanguageSpec = LanguageSpec {
    key_before_equals: true,
    ..code_spec(CommentStyle::HashStrict, false, false, HCL_KW, EMPTY)
};
static SPEC_NIX: LanguageSpec = LanguageSpec {
    key_before_equals: true,
    ..code_spec(CommentStyle::HashStrict, false, false, NIX_KW, EMPTY)
};
static SPEC_IGNORE: LanguageSpec = LanguageSpec {
    mode: ScanMode::Ignore,
    comments: CommentStyle::Hash,
    single_quote: false,
    backtick: false,
    key_before_colon: false,
    key_before_equals: false,
    case_insensitive_kw: false,
    keywords: EMPTY,
    types: EMPTY,
};
static SPEC_DIFF: LanguageSpec = LanguageSpec {
    mode: ScanMode::Diff,
    comments: CommentStyle::None,
    single_quote: false,
    backtick: false,
    key_before_colon: false,
    key_before_equals: false,
    case_insensitive_kw: false,
    keywords: EMPTY,
    types: EMPTY,
};
static SPEC_LOG: LanguageSpec = LanguageSpec {
    mode: ScanMode::Log,
    comments: CommentStyle::None,
    single_quote: true,
    backtick: false,
    key_before_colon: false,
    key_before_equals: true,
    case_insensitive_kw: false,
    keywords: EMPTY,
    types: EMPTY,
};
