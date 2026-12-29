//! File-type resolution from basename, compound patterns, extensions, and shebangs.

/// Supported syntax language identifiers (all window-local, zero dependencies).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LanguageId {
    Dotenv,
    Ini,
    Properties,
    Toml,
    Yaml,
    Json,
    Jsonc,
    Markdown,
    Xml,
    Html,
    Css,
    Csv,
    Rust,
    Python,
    JavaScript,
    TypeScript,
    Go,
    C,
    Cpp,
    CSharp,
    Java,
    Kotlin,
    Swift,
    Ruby,
    Perl,
    Php,
    Lua,
    Zig,
    Sql,
    GraphQl,
    Proto,
    Shell,
    PowerShell,
    Batch,
    Dockerfile,
    Makefile,
    Cmake,
    Hcl,
    Nix,
    Ignore,
    Diff,
    Log,
}

const EXACT_NAMES: &[(&str, LanguageId)] = &[
    (".env", LanguageId::Dotenv),
    ("dockerfile", LanguageId::Dockerfile),
    ("containerfile", LanguageId::Dockerfile),
    ("makefile", LanguageId::Makefile),
    ("gnumakefile", LanguageId::Makefile),
    ("justfile", LanguageId::Makefile),
    ("procfile", LanguageId::Dotenv),
    ("cmakelists.txt", LanguageId::Cmake),
    ("cargo.lock", LanguageId::Toml),
    (".gitignore", LanguageId::Ignore),
    (".dockerignore", LanguageId::Ignore),
    (".helmignore", LanguageId::Ignore),
    ("codeowners", LanguageId::Ignore),
    (".editorconfig", LanguageId::Ini),
    (".npmrc", LanguageId::Ini),
    (".prettierrc", LanguageId::Json),
    (".eslintrc", LanguageId::Json),
];

const ENV_VARIANT_SUFFIXES: &[&str] = &[
    ".example",
    ".sample",
    ".template",
    ".local",
    ".development",
    ".dev",
    ".production",
    ".prod",
    ".staging",
    ".test",
    ".dist",
    ".default",
];

const EXTENSIONS: &[(&str, LanguageId)] = &[
    // Config and data
    ("env", LanguageId::Dotenv),
    ("ini", LanguageId::Ini),
    ("cfg", LanguageId::Ini),
    ("conf", LanguageId::Ini),
    ("properties", LanguageId::Properties),
    ("toml", LanguageId::Toml),
    ("yaml", LanguageId::Yaml),
    ("yml", LanguageId::Yaml),
    ("json", LanguageId::Json),
    ("jsonc", LanguageId::Jsonc),
    ("json5", LanguageId::Jsonc),
    ("jsonl", LanguageId::Json),
    ("ndjson", LanguageId::Json),
    ("xml", LanguageId::Xml),
    ("svg", LanguageId::Xml),
    ("plist", LanguageId::Xml),
    ("md", LanguageId::Markdown),
    ("markdown", LanguageId::Markdown),
    ("csv", LanguageId::Csv),
    ("tsv", LanguageId::Csv),
    // Web and UI
    ("js", LanguageId::JavaScript),
    ("mjs", LanguageId::JavaScript),
    ("cjs", LanguageId::JavaScript),
    ("jsx", LanguageId::JavaScript),
    ("ts", LanguageId::TypeScript),
    ("mts", LanguageId::TypeScript),
    ("cts", LanguageId::TypeScript),
    ("tsx", LanguageId::TypeScript),
    ("html", LanguageId::Html),
    ("htm", LanguageId::Html),
    ("vue", LanguageId::Html),
    ("svelte", LanguageId::Html),
    ("css", LanguageId::Css),
    ("scss", LanguageId::Css),
    ("sass", LanguageId::Css),
    ("less", LanguageId::Css),
    ("graphql", LanguageId::GraphQl),
    ("gql", LanguageId::GraphQl),
    // Systems and backend
    ("rs", LanguageId::Rust),
    ("py", LanguageId::Python),
    ("pyi", LanguageId::Python),
    ("go", LanguageId::Go),
    ("c", LanguageId::C),
    ("h", LanguageId::C),
    ("cpp", LanguageId::Cpp),
    ("hpp", LanguageId::Cpp),
    ("cc", LanguageId::Cpp),
    ("cxx", LanguageId::Cpp),
    ("cs", LanguageId::CSharp),
    ("java", LanguageId::Java),
    ("kt", LanguageId::Kotlin),
    ("kts", LanguageId::Kotlin),
    ("swift", LanguageId::Swift),
    ("rb", LanguageId::Ruby),
    ("pl", LanguageId::Perl),
    ("pm", LanguageId::Perl),
    ("php", LanguageId::Php),
    ("lua", LanguageId::Lua),
    ("zig", LanguageId::Zig),
    ("sql", LanguageId::Sql),
    ("proto", LanguageId::Proto),
    // Shell, infrastructure, diff, and log
    ("sh", LanguageId::Shell),
    ("bash", LanguageId::Shell),
    ("zsh", LanguageId::Shell),
    ("fish", LanguageId::Shell),
    ("ps1", LanguageId::PowerShell),
    ("psm1", LanguageId::PowerShell),
    ("psd1", LanguageId::PowerShell),
    ("bat", LanguageId::Batch),
    ("cmd", LanguageId::Batch),
    ("dockerfile", LanguageId::Dockerfile),
    ("mk", LanguageId::Makefile),
    ("cmake", LanguageId::Cmake),
    ("tf", LanguageId::Hcl),
    ("tfvars", LanguageId::Hcl),
    ("hcl", LanguageId::Hcl),
    ("nix", LanguageId::Nix),
    ("diff", LanguageId::Diff),
    ("patch", LanguageId::Diff),
    ("log", LanguageId::Log),
];

const SHEBANG_INTERPRETERS: &[(&str, LanguageId)] = &[
    ("sh", LanguageId::Shell),
    ("bash", LanguageId::Shell),
    ("zsh", LanguageId::Shell),
    ("ash", LanguageId::Shell),
    ("dash", LanguageId::Shell),
    ("fish", LanguageId::Shell),
    ("python", LanguageId::Python),
    ("node", LanguageId::JavaScript),
    ("deno", LanguageId::TypeScript),
    ("bun", LanguageId::TypeScript),
    ("ruby", LanguageId::Ruby),
    ("perl", LanguageId::Perl),
    ("php", LanguageId::Php),
    ("lua", LanguageId::Lua),
    ("pwsh", LanguageId::PowerShell),
    ("powershell", LanguageId::PowerShell),
];

/// Resolve a language from basename first, then an optional leading shebang line.
#[cfg(test)]
pub(crate) fn detect_language(filename: &str, leading_line: Option<&str>) -> Option<LanguageId> {
    detect_filename(filename).or_else(|| leading_line.and_then(detect_shebang))
}

/// Resolve a language from a file's basename (exact name, compound pattern, or extension).
pub(crate) fn detect_filename(filename: &str) -> Option<LanguageId> {
    let lower = filename.to_ascii_lowercase();
    if let Some((_, lang)) = EXACT_NAMES.iter().find(|(name, _)| *name == lower) {
        return Some(*lang);
    }
    if let Some(lang) = detect_compound_name(&lower) {
        return Some(lang);
    }
    let ext = lower.rsplit_once('.').map(|(_, e)| e)?;
    lookup_extension(ext)
}

pub(crate) fn lookup_extension(ext: &str) -> Option<LanguageId> {
    EXTENSIONS
        .iter()
        .find(|(candidate, _)| *candidate == ext)
        .map(|(_, lang)| *lang)
}

fn detect_compound_name(lower: &str) -> Option<LanguageId> {
    if is_dotenv_compound(lower) {
        return Some(LanguageId::Dotenv);
    }
    if lower.starts_with("dockerfile.") || lower.starts_with("containerfile.") {
        return Some(LanguageId::Dockerfile);
    }
    if lower.starts_with("tsconfig") && lower.ends_with(".json") {
        return Some(LanguageId::Jsonc);
    }
    None
}

fn is_dotenv_compound(lower: &str) -> bool {
    if lower.starts_with(".env.") || lower.ends_with(".env") {
        return true;
    }
    ENV_VARIANT_SUFFIXES.iter().any(|suffix| {
        lower.strip_suffix(suffix).is_some_and(|stem| {
            stem == "env"
                || stem.starts_with("env.")
                || stem.ends_with(".env")
                || stem.contains(".env.")
        })
    })
}

/// Resolve a language from a leading `#!` shebang line (e.g. `#!/usr/bin/env python3`).
pub(crate) fn detect_shebang(first_line: &str) -> Option<LanguageId> {
    let rest = first_line.strip_prefix("#!")?.trim();
    let mut parts = rest.split_whitespace();
    let first = parts.next()?;
    let base = first.rsplit('/').next().unwrap_or(first);
    let interp = if base == "env" {
        parts.find(|token| !token.starts_with('-'))?
    } else {
        base
    };
    let normalized = interp
        .rsplit('/')
        .next()
        .unwrap_or(interp)
        .to_ascii_lowercase();
    let stem = normalized.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    SHEBANG_INTERPRETERS
        .iter()
        .find(|(name, _)| *name == stem || *name == normalized)
        .map(|(_, lang)| *lang)
}
