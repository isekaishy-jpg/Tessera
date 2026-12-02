//! Build the guest environment before any module text is compiled.

use crate::deadline::Watchdog;
use mlua::chunk::Compiler;
use mlua::{Lua, Result, StdLib, Table, Value};

#[cfg(test)]
#[path = "../tests/boundaries/environment.rs"]
mod tests;

/// Luau's highest optimization level, which adds optimizations that harm debuggability, such as
/// inlining, to the default level.
const OPTIMIZATION_LEVEL: u8 = 2;

/// Base functions and constants available in each module.
const GLOBALS: &str = "assert error ipairs next pairs pcall rawequal rawlen select tonumber \
         tostring type typeof unpack xpcall _VERSION";

/// Approved members of each shared library in the pinned Luau runtime.
const LIBRARIES: &[(&str, &str)] = &[
    (
        "math",
        "abs acos asin atan atan2 ceil clamp cos cosh deg e exp floor fmod frexp huge isfinite \
         isinf isnan ldexp lerp log log10 map max min modf nan noise phi pi pow rad random \
         randomseed round sign sin sinh sqrt sqrt2 tan tanh tau",
    ),
    (
        "string",
        "byte char find format gmatch gsub len lower match pack packsize rep reverse split sub \
         unpack upper",
    ),
    (
        "table",
        "clear clone concat create find foreach foreachi freeze getn insert isfrozen maxn move \
         pack remove sort unpack",
    ),
    ("utf8", "char charpattern codepoint codes len offset"),
    (
        "bit32",
        "arshift band bnot bor btest bxor byteswap countlz countrz extract lrotate lshift \
         replace rrotate rshift",
    ),
    (
        "vector",
        "abs angle ceil clamp create cross dot floor lerp magnitude max min normalize one sign \
         zero",
    ),
    (
        "buffer",
        "copy create fill fromstring len readbits readf32 readf64 readi16 readi32 readi8 \
         readstring readu16 readu32 readu8 tostring writebits writef32 writef64 writei16 \
         writei32 writei8 writestring writeu16 writeu32 writeu8",
    ),
    ("os", "clock date difftime time"),
];

/// Load only the libraries used by the approved guest surface.
pub(super) fn libraries() -> StdLib {
    StdLib::MATH
        | StdLib::STRING
        | StdLib::TABLE
        | StdLib::BIT
        | StdLib::UTF8
        | StdLib::BUFFER
        | StdLib::VECTOR
        | StdLib::OS
}

/// Insert the expression return after leading comments so compiler directives keep their scope.
pub(super) fn expression(source: &str) -> String {
    let mut body = source;
    loop {
        body = body.trim_start_matches([' ', '\t', '\r', '\n', '\x0b', '\x0c']);
        let Some(comment) = body.strip_prefix("--") else {
            break;
        };
        if let Some(bracket) = comment.strip_prefix('[') {
            let rest = bracket.trim_start_matches('=');
            if let Some(content) = rest.strip_prefix('[') {
                let equals = &bracket[..bracket.len() - rest.len()];
                let close = format!("]{equals}]");
                let Some((_, tail)) = content.split_once(&close) else {
                    break;
                };
                body = tail;
                continue;
            }
        }
        let end = comment.find(['\r', '\n']).unwrap_or(comment.len());
        body = &comment[end..];
    }
    let header = &source[..source.len() - body.len()];
    format!("{header}return {body}")
}

/// Prune the original tables because primitive values can share their library's methods.
pub(super) fn configure(lua: &Lua, watchdog: &Watchdog) -> Result<Compiler> {
    let globals = lua.globals();
    let mut disabled = Vec::new();
    retain(
        &globals,
        |key| {
            GLOBALS.split_whitespace().any(|name| name == key)
                || LIBRARIES.iter().any(|(name, _)| *name == key)
        },
        |key| disabled.push(key),
    )?;
    for &(name, members) in LIBRARIES {
        let table: Table = globals.raw_get(name)?;
        retain(
            &table,
            |key| members.split_whitespace().any(|member| member == key),
            |key| disabled.push(format!("{name}.{key}")),
        )?;
    }
    watchdog.install_protection(lua, &globals)?;
    lua.sandbox(true)?;
    // Luau can inline a builtin independently of the value in the global table.
    Ok(Compiler::new()
        .set_optimization_level(OPTIMIZATION_LEVEL)
        .set_disabled_builtins(disabled))
}

/// Remove unapproved keys and report their names to the compiler configuration.
fn retain(
    table: &Table,
    keep: impl Fn(&str) -> bool,
    mut removed: impl FnMut(String),
) -> Result<()> {
    let keys = table
        .clone()
        .pairs::<String, Value>()
        .map(|entry| entry.map(|(key, _)| key))
        .collect::<Result<Vec<_>>>()?;
    for key in keys {
        if !keep(&key) {
            table.raw_remove(key.as_str())?;
            removed(key);
        }
    }
    Ok(())
}
