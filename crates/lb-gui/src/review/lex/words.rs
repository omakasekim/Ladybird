//! Keyword and built-in type tables of the diff lexer.

type Words = &'static [&'static str];

pub const CONSTANTS: Words = &["true", "false", "yes", "no", "null", "on", "off", "True", "False"];

pub const RUST: Words = &[
    "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern",
    "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub",
    "ref", "return", "self", "Self", "static", "struct", "super", "trait", "true", "type", "union",
    "unsafe", "use", "where", "while", "yield",
];
pub const RUST_TYPES: Words = &[
    "bool", "char", "f32", "f64", "i8", "i16", "i32", "i64", "i128", "isize", "str", "u8", "u16",
    "u32", "u64", "u128", "usize",
];

pub const C: Words = &[
    "alignas", "alignof", "asm", "auto", "break", "case", "catch", "class", "co_await", "co_return",
    "co_yield", "concept", "const", "consteval", "constexpr", "constinit", "const_cast", "continue",
    "decltype", "default", "delete", "do", "dynamic_cast", "else", "enum", "explicit", "export",
    "extern", "false", "final", "fn", "for", "friend", "goto", "if", "inline", "let", "mutable",
    "namespace", "new", "nil", "noexcept", "NULL", "nullptr", "operator", "override", "private",
    "protected", "public", "register", "reinterpret_cast", "requires", "restrict", "return", "self",
    "sizeof", "static", "static_assert", "static_cast", "struct", "super", "switch", "template",
    "this", "thread_local", "throw", "true", "try", "typedef", "typeid", "typename", "union",
    "using", "var", "virtual", "volatile", "while", "uniform", "varying",
];
pub const C_TYPES: Words = &[
    "bool", "char", "char8_t", "char16_t", "char32_t", "double", "f32", "float", "i32", "id", "int",
    "int8_t", "int16_t", "int32_t", "int64_t", "intptr_t", "long", "ptrdiff_t", "short", "signed",
    "size_t", "ssize_t", "u32", "uint8_t", "uint16_t", "uint32_t", "uint64_t", "uintptr_t",
    "unsigned", "vec2", "vec3", "vec4", "mat4", "void", "wchar_t",
];

pub const CSHARP: Words = &[
    "abstract", "as", "async", "await", "base", "break", "case", "catch", "checked", "class",
    "const", "continue", "default", "delegate", "do", "else", "enum", "event", "explicit", "extern",
    "false", "finally", "fixed", "for", "foreach", "get", "goto", "if", "implicit", "in", "init",
    "interface", "internal", "is", "lock", "namespace", "new", "null", "operator", "out",
    "override", "params", "partial", "private", "protected", "public", "readonly", "record", "ref",
    "required", "return", "sealed", "set", "sizeof", "static", "struct", "switch", "this", "throw",
    "true", "try", "typeof", "unsafe", "using", "var", "virtual", "volatile", "when", "where",
    "while", "with", "yield",
];
pub const CSHARP_TYPES: Words = &[
    "bool", "byte", "char", "decimal", "double", "dynamic", "float", "int", "long", "nint",
    "object", "sbyte", "short", "string", "uint", "ulong", "ushort", "void",
];

pub const GO: Words = &[
    "break", "case", "chan", "const", "continue", "default", "defer", "else", "fallthrough",
    "false", "for", "func", "go", "goto", "if", "import", "interface", "iota", "map", "module",
    "nil", "package", "range", "replace", "require", "return", "select", "struct", "switch", "true",
    "type", "var",
];
pub const GO_TYPES: Words = &[
    "any", "bool", "byte", "complex64", "complex128", "error", "float32", "float64", "int", "int8",
    "int16", "int32", "int64", "rune", "string", "uint", "uint8", "uint16", "uint32", "uint64",
    "uintptr",
];

pub const JAVA: Words = &[
    "abstract", "assert", "break", "case", "catch", "class", "continue", "def", "default", "do",
    "else", "enum", "extends", "false", "final", "finally", "for", "if", "implements", "import",
    "instanceof", "interface", "native", "new", "null", "package", "permits", "private",
    "protected", "public", "record", "return", "sealed", "static", "super", "switch",
    "synchronized", "this", "throw", "throws", "transient", "true", "try", "var", "volatile",
    "while", "yield",
];
pub const JAVA_TYPES: Words = &[
    "boolean", "byte", "char", "double", "float", "int", "long", "short", "void",
];

pub const KOTLIN: Words = &[
    "abstract", "actual", "as", "break", "by", "catch", "class", "companion", "const",
    "constructor", "continue", "crossinline", "data", "do", "else", "enum", "expect", "false",
    "finally", "for", "fun", "get", "if", "import", "in", "infix", "init", "inline", "inner",
    "interface", "internal", "is", "it", "lateinit", "noinline", "null", "object", "open",
    "operator", "out", "override", "package", "private", "protected", "public", "reified", "return",
    "sealed", "set", "super", "suspend", "tailrec", "this", "throw", "true", "try", "typealias",
    "val", "value", "var", "vararg", "when", "where", "while",
];

pub const SWIFT: Words = &[
    "actor", "any", "as", "associatedtype", "async", "await", "break", "case", "catch", "class",
    "continue", "convenience", "default", "defer", "deinit", "do", "else", "enum", "extension",
    "fallthrough", "false", "fileprivate", "final", "for", "func", "get", "guard", "if", "import",
    "in", "indirect", "init", "inout", "internal", "is", "lazy", "let", "mutating", "nil",
    "nonisolated", "nonmutating", "open", "operator", "override", "private", "protocol", "public",
    "repeat", "required", "rethrows", "return", "self", "Self", "set", "some", "static", "struct",
    "subscript", "super", "switch", "throw", "throws", "true", "try", "typealias", "unowned", "var",
    "weak", "where", "while",
];

pub const SCALA: Words = &[
    "abstract", "case", "catch", "class", "def", "do", "else", "end", "enum", "export", "extends",
    "extension", "false", "final", "finally", "for", "given", "if", "implicit", "import", "lazy",
    "match", "new", "null", "object", "opaque", "override", "package", "private", "protected",
    "return", "sealed", "super", "then", "this", "throw", "trait", "true", "try", "type", "using",
    "val", "var", "while", "with", "yield",
];

pub const DART: Words = &[
    "abstract", "as", "assert", "async", "await", "base", "break", "case", "catch", "class",
    "const", "continue", "covariant", "default", "do", "else", "enum", "export", "extends",
    "extension", "external", "factory", "false", "final", "finally", "for", "get", "if",
    "implements", "import", "in", "interface", "is", "late", "library", "mixin", "new", "null",
    "on", "operator", "part", "required", "rethrow", "return", "sealed", "set", "show", "static",
    "super", "switch", "this", "throw", "true", "try", "typedef", "var", "when", "while", "with",
    "yield",
];
pub const DART_TYPES: Words = &["bool", "double", "dynamic", "int", "num", "void"];

pub const ZIG: Words = &[
    "align", "allowzero", "and", "anyframe", "anytype", "asm", "async", "await", "break",
    "callconv", "catch", "comptime", "const", "continue", "defer", "else", "enum", "errdefer",
    "error", "export", "extern", "false", "fn", "for", "if", "inline", "linksection", "noalias",
    "null", "opaque", "or", "orelse", "packed", "pub", "resume", "return", "struct", "suspend",
    "switch", "test", "threadlocal", "true", "try", "undefined", "union", "unreachable", "var",
    "volatile", "while",
];
pub const ZIG_TYPES: Words = &[
    "anyerror", "bool", "c_int", "comptime_int", "f32", "f64", "i8", "i16", "i32", "i64", "isize",
    "noreturn", "type", "u8", "u16", "u32", "u64", "usize", "void",
];

pub const PROTO: Words = &[
    "enum", "extend", "extensions", "false", "import", "map", "message", "oneof", "option",
    "optional", "package", "public", "repeated", "required", "reserved", "returns", "rpc",
    "service", "stream", "syntax", "true",
];
pub const PROTO_TYPES: Words = &[
    "bool", "bytes", "double", "fixed32", "fixed64", "float", "int32", "int64", "sfixed32",
    "sfixed64", "sint32", "sint64", "string", "uint32", "uint64",
];

pub const JS: Words = &[
    "abstract", "as", "async", "await", "break", "case", "catch", "class", "const", "continue",
    "debugger", "declare", "default", "delete", "do", "else", "enum", "export", "extends", "false",
    "finally", "for", "from", "function", "get", "if", "implements", "import", "in", "infer",
    "instanceof", "interface", "is", "keyof", "let", "namespace", "new", "null", "of", "override",
    "private", "protected", "public", "readonly", "return", "satisfies", "set", "static", "super",
    "switch", "this", "throw", "true", "try", "type", "typeof", "undefined", "var", "void", "while",
    "with", "yield",
];
pub const JS_TYPES: Words = &[
    "any", "bigint", "boolean", "never", "number", "object", "string", "symbol", "unknown",
];

pub const PYTHON: Words = &[
    "and", "as", "assert", "async", "await", "break", "case", "class", "continue", "def", "del",
    "elif", "else", "except", "False", "finally", "for", "from", "global", "if", "import", "in",
    "is", "lambda", "match", "None", "nonlocal", "not", "or", "pass", "raise", "return", "self",
    "cls", "True", "try", "while", "with", "yield",
];
pub const PYTHON_TYPES: Words = &[
    "bool", "bytes", "dict", "float", "frozenset", "int", "list", "object", "set", "str", "tuple",
    "type",
];

pub const RUBY: Words = &[
    "alias", "and", "attr_accessor", "attr_reader", "attr_writer", "begin", "break", "case",
    "class", "def", "do", "else", "elsif", "end", "ensure", "extend", "false", "for", "if", "in",
    "include", "loop", "module", "next", "nil", "not", "or", "private", "protected", "public",
    "raise", "redo", "require", "require_relative", "rescue", "retry", "return", "self", "super",
    "then", "true", "undef", "unless", "until", "when", "while", "yield",
];

pub const PHP: Words = &[
    "abstract", "and", "as", "break", "case", "catch", "class", "clone", "const", "continue",
    "declare", "default", "do", "echo", "else", "elseif", "enum", "extends", "false", "final",
    "finally", "fn", "for", "foreach", "function", "global", "goto", "if", "implements", "include",
    "include_once", "instanceof", "interface", "isset", "match", "namespace", "new", "null", "or",
    "print", "private", "protected", "public", "readonly", "require", "require_once", "return",
    "static", "switch", "throw", "trait", "true", "try", "unset", "use", "while", "yield",
];
pub const PHP_TYPES: Words = &[
    "array", "bool", "callable", "float", "int", "iterable", "mixed", "never", "object", "string",
    "void",
];

pub const LUA: Words = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "goto", "if", "in",
    "local", "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

pub const ELIXIR: Words = &[
    "after", "alias", "and", "case", "catch", "cond", "def", "defimpl", "defmacro", "defmodule",
    "defp", "defprotocol", "defstruct", "do", "else", "end", "false", "fn", "for", "if", "import",
    "in", "nil", "not", "or", "quote", "raise", "receive", "require", "rescue", "true", "try",
    "unless", "unquote", "use", "when", "with",
];

pub const SHELL: Words = &[
    "break", "case", "continue", "do", "done", "elif", "else", "end", "esac", "eval", "exec",
    "exit", "export", "fi", "for", "function", "if", "in", "local", "readonly", "return", "select",
    "set", "shift", "source", "then", "trap", "unset", "until", "while",
];
pub const DOCKER: Words = &[
    "ADD", "ARG", "CMD", "COPY", "ENTRYPOINT", "ENV", "EXPOSE", "FROM", "HEALTHCHECK", "LABEL",
    "MAINTAINER", "ONBUILD", "RUN", "SHELL", "STOPSIGNAL", "USER", "VOLUME", "WORKDIR",
];
pub const POWERSHELL: Words = &[
    "begin", "break", "catch", "class", "continue", "do", "else", "elseif", "end", "exit",
    "finally", "for", "foreach", "function", "if", "in", "param", "process", "return", "switch",
    "throw", "trap", "try", "until", "using", "while",
];
pub const MAKE: Words = &[
    "define", "else", "endef", "endif", "export", "ifdef", "ifeq", "ifndef", "ifneq", "include",
    "override", "set", "unexport", "vpath",
];

pub const SQL: Words = &[
    "add", "all", "alter", "and", "as", "asc", "begin", "between", "by", "cascade", "case", "check",
    "column", "commit", "conflict", "constraint", "create", "cross", "default", "delete", "desc",
    "distinct", "do", "drop", "else", "end", "except", "exists", "foreign", "from", "full",
    "function", "grant", "group", "having", "if", "in", "index", "inner", "insert", "intersect",
    "into", "is", "join", "key", "left", "like", "limit", "not", "null", "offset", "on", "or",
    "order", "outer", "over", "partition", "primary", "references", "replace", "returning",
    "returns", "revoke", "right", "rollback", "select", "set", "table", "then", "transaction",
    "trigger", "truncate", "union", "unique", "update", "using", "values", "view", "when", "where",
    "with",
];
pub const SQL_TYPES: Words = &[
    "bigint", "blob", "boolean", "bytea", "char", "date", "decimal", "double", "float", "int",
    "integer", "json", "jsonb", "numeric", "real", "serial", "smallint", "text", "time",
    "timestamp", "timestamptz", "uuid", "varchar",
];

pub const GRAPHQL: Words = &[
    "directive", "enum", "extend", "false", "fragment", "implements", "input", "interface",
    "mutation", "null", "on", "query", "scalar", "schema", "subscription", "true", "type", "union",
];

pub const HCL: Words = &[
    "check", "data", "dynamic", "false", "for", "for_each", "if", "in", "import", "locals",
    "module", "moved", "null", "output", "provider", "resource", "terraform", "true", "variable",
];

pub const NIX: Words = &[
    "assert", "else", "false", "if", "import", "in", "inherit", "let", "null", "or", "rec", "then",
    "true", "with",
];

pub const CSS: Words = &[
    "and", "auto", "from", "important", "inherit", "initial", "none", "not", "only", "or", "to",
    "unset",
];
