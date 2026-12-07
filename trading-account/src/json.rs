//! Lightweight byte-slice JSON object/array helpers on JSON already validated by
//! `serde_json::from_slice::<IgnoredAny>`, avoiding per-struct `serde::Deserialize` monomorphizations
//! and `serde_json::Value` bloat in the contract wasm.
use near_sdk::json_types::{Base58CryptoHash, U128, U64};
use near_sdk::serde::de::IgnoredAny;
use near_sdk::serde::Deserialize;
use near_sdk::{serde_json, AccountId, PublicKey};
use std::borrow::Cow;

#[inline(never)]
pub fn syntax_ok(b: &[u8]) -> bool {
    serde_json::from_slice::<IgnoredAny>(b).is_ok()
}

pub fn trim(mut b: &[u8]) -> &[u8] {
    while let Some((&c, rest)) = b.split_first() {
        if matches!(c, b' ' | b'\t' | b'\n' | b'\r') {
            b = rest;
        } else {
            break;
        }
    }
    while let Some((&c, rest)) = b.split_last() {
        if matches!(c, b' ' | b'\t' | b'\n' | b'\r') {
            b = rest;
        } else {
            break;
        }
    }
    b
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    i
}

fn skip_str(b: &[u8], i: usize) -> Option<usize> {
    let mut off = i + 1;
    let mut s = b.get(off..)?;
    loop {
        let pos = s.iter().position(|&c| c == b'"' || c == b'\\')?;
        if s[pos] == b'"' {
            return Some(off + pos + 1);
        }
        let step = pos + 2;
        s = s.get(step..)?;
        off += step;
    }
}

fn skip_val(b: &[u8], i: usize) -> Option<usize> {
    let i = skip_ws(b, i);
    if i >= b.len() {
        return None;
    }
    match b[i] {
        b'"' => skip_str(b, i),
        b'{' | b'[' => {
            let mut d = 1usize;
            let mut j = i + 1;
            while let Some(pos) = b[j..].iter().position(|&c| matches!(c, b'"' | b'{' | b'[' | b'}' | b']')) {
                j += pos;
                match b[j] {
                    b'"' => j = skip_str(b, j)?,
                    b'{' | b'[' => {
                        d += 1;
                        j += 1;
                    }
                    _ => {
                        d -= 1;
                        j += 1;
                        if d == 0 {
                            return Some(j);
                        }
                    }
                }
            }
            None
        }
        _ => {
            let rest = &b[i..];
            let end = rest
                .iter()
                .position(|&c| matches!(c, b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r'))
                .unwrap_or(rest.len());
            (end > 0).then_some(i + end)
        }
    }
}

fn parse_key(raw: &[u8]) -> Option<Cow<'_, str>> {
    let inner = raw.strip_prefix(b"\"")?.strip_suffix(b"\"")?;
    if !inner.contains(&b'\\') && inner.iter().all(|&c| c >= 0x20) {
        std::str::from_utf8(inner).ok().map(Cow::Borrowed)
    } else {
        serde_json::from_slice::<String>(raw).ok().map(Cow::Owned)
    }
}

#[inline(never)]
pub fn array_items(b: &[u8]) -> Option<Vec<&[u8]>> {
    let b = trim(b);
    if !b.starts_with(b"[") || !b.ends_with(b"]") {
        return None;
    }
    let mut out = vec![];
    let mut i = skip_ws(b, 1);
    if i < b.len() && b[i] == b']' {
        return (i + 1 == b.len()).then_some(out);
    }
    while i < b.len() {
        let start = skip_ws(b, i);
        if start >= b.len() || b[start] == b']' {
            return None;
        }
        let end = skip_val(b, start)?;
        out.push(&b[start..end]);
        i = skip_ws(b, end);
        if i < b.len() && b[i] == b',' {
            i += 1;
        } else if i < b.len() && b[i] == b']' {
            if i + 1 != b.len() {
                return None;
            }
            break;
        } else {
            return None;
        }
    }
    Some(out)
}

#[inline(never)]
pub fn object_entries(b: &[u8]) -> Option<Vec<(Cow<'_, str>, &[u8])>> {
    let b = trim(b);
    if !b.starts_with(b"{") || !b.ends_with(b"}") {
        return None;
    }
    let mut out: Vec<(Cow<'_, str>, &[u8])> = vec![];
    let mut i = skip_ws(b, 1);
    if i < b.len() && b[i] == b'}' {
        return (i + 1 == b.len()).then_some(out);
    }
    while i < b.len() {
        let ks = skip_ws(b, i);
        if ks >= b.len() || b[ks] != b'"' {
            return None;
        }
        let ke = skip_str(b, ks)?;
        let k = parse_key(&b[ks..ke])?;
        let mut c = skip_ws(b, ke);
        if c >= b.len() || b[c] != b':' {
            return None;
        }
        c += 1;
        let vs = skip_ws(b, c);
        let ve = skip_val(b, vs)?;
        if let Some(pos) = out.iter().position(|(ek, _)| ek == &k) {
            out[pos].1 = &b[vs..ve];
        } else {
            out.push((k, &b[vs..ve]));
        }
        i = skip_ws(b, ve);
        if i < b.len() && b[i] == b',' {
            i += 1;
        } else if i < b.len() && b[i] == b'}' {
            if i + 1 != b.len() {
                return None;
            }
            break;
        } else {
            return None;
        }
    }
    Some(out)
}

#[inline(never)]
pub fn field<'a>(b: &'a [u8], key: &str) -> Option<&'a [u8]> {
    object_entries(b)?.into_iter().find(|(k, _)| k.as_ref() == key).map(|(_, v)| v)
}

#[inline(never)]
pub fn str_field(b: &[u8], key: &str) -> Option<String> {
    de_str(field(b, key)?)
}

#[inline(never)]
pub fn de_str(v: &[u8]) -> Option<String> {
    let v = trim(v);
    if let Some(inner) = v.strip_prefix(b"\"").and_then(|s| s.strip_suffix(b"\"")) {
        if inner.iter().all(|&c| c >= 0x20 && c != b'"' && c != b'\\') {
            return std::str::from_utf8(inner).ok().map(str::to_string);
        }
    }
    serde_json::from_slice(v).ok()
}

#[inline(never)]
pub fn de_account(v: &[u8]) -> Option<AccountId> {
    let v = trim(v);
    if let Some(inner) = v.strip_prefix(b"\"").and_then(|s| s.strip_suffix(b"\"")) {
        if inner.iter().all(|&c| c >= 0x20 && c != b'"' && c != b'\\') {
            return std::str::from_utf8(inner).ok()?.parse().ok();
        }
    }
    serde_json::from_slice(v).ok()
}

#[inline(never)]
pub fn de_bool(v: &[u8]) -> Option<bool> {
    match trim(v) {
        b"true" => Some(true),
        b"false" => Some(false),
        _ => None,
    }
}

#[inline(never)]
pub fn de_u8(v: &[u8]) -> Option<u8> {
    u8::try_from(de_u64(v)?).ok()
}

#[inline(never)]
pub fn de_u16(v: &[u8]) -> Option<u16> {
    u16::try_from(de_u64(v)?).ok()
}

#[inline(never)]
pub fn de_u32(v: &[u8]) -> Option<u32> {
    u32::try_from(de_u64(v)?).ok()
}

#[inline(never)]
pub fn de_u64(v: &[u8]) -> Option<u64> {
    let v = trim(v);
    let ok = v == b"0"
        || (v.first().is_some_and(|&c| (b'1'..=b'9').contains(&c)) && v.iter().all(u8::is_ascii_digit));
    if !ok {
        return None;
    }
    std::str::from_utf8(v).ok()?.parse().ok()
}

#[inline(never)]
pub fn de_u64_str(v: &[u8]) -> Option<u64> {
    u64::try_from(de_u128(v)?).ok()
}

#[inline(never)]
pub fn de_u128(v: &[u8]) -> Option<u128> {
    let v = trim(v);
    if let Some(inner) = v.strip_prefix(b"\"").and_then(|s| s.strip_suffix(b"\"")) {
        if !inner.is_empty() && inner.iter().all(u8::is_ascii_digit) {
            return std::str::from_utf8(inner).ok()?.parse().ok();
        }
    }
    serde_json::from_slice::<U128>(v).ok().map(|x| x.0)
}

#[inline(never)]
pub fn de_vec_str(v: &[u8]) -> Option<Vec<String>> {
    let items = array_items(v)?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(de_str(item)?);
    }
    Some(out)
}

#[inline(never)]
pub fn de_vec_u32(v: &[u8]) -> Option<Vec<u32>> {
    let items = array_items(v)?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(de_u32(item)?);
    }
    Some(out)
}

pub struct Obj<'a>(pub Vec<(Cow<'a, str>, &'a [u8])>);

impl<'a> Obj<'a> {
    /// Parses a JSON object slice; rejects duplicate keys and, when `allowed` is `Some`,
    /// any key outside `allowed` (`deny_unknown_fields`).
    #[inline(never)]
    pub fn open(b: &'a [u8], allowed: Option<&[&str]>) -> Option<Self> {
        let t = trim(b);
        if !t.starts_with(b"{") || !t.ends_with(b"}") {
            return None;
        }
        let mut out: Vec<(Cow<'a, str>, &'a [u8])> = vec![];
        let mut i = skip_ws(t, 1);
        if i < t.len() && t[i] == b'}' {
            return (i + 1 == t.len()).then_some(Self(out));
        }
        while i < t.len() {
            let ks = skip_ws(t, i);
            if ks >= t.len() || t[ks] != b'"' {
                return None;
            }
            let ke = skip_str(t, ks)?;
            let k = parse_key(&t[ks..ke])?;
            if out.iter().any(|(ek, _)| ek == &k) {
                return None;
            }
            if allowed.is_some_and(|a| !a.contains(&k.as_ref())) {
                return None;
            }
            let mut c = skip_ws(t, ke);
            if c >= t.len() || t[c] != b':' {
                return None;
            }
            c += 1;
            let vs = skip_ws(t, c);
            let ve = skip_val(t, vs)?;
            out.push((k, &t[vs..ve]));
            i = skip_ws(t, ve);
            if i < t.len() && t[i] == b',' {
                i += 1;
            } else if i < t.len() && t[i] == b'}' {
                if i + 1 != t.len() {
                    return None;
                }
                break;
            } else {
                return None;
            }
        }
        Some(Self(out))
    }

    #[inline(never)]
    pub fn raw(&self, k: &str) -> Option<&'a [u8]> {
        self.0.iter().find(|(ek, _)| ek.as_ref() == k).map(|(_, v)| *v)
    }

    pub fn fields(&self) -> &[(std::borrow::Cow<'a, str>, &'a [u8])] {
        &self.0
    }

    /// Returns `Some(raw)` if present and non-null, `None` if absent or JSON `null`.
    #[inline(never)]
    pub fn raw_opt(&self, k: &str) -> Option<&'a [u8]> {
        self.raw(k).filter(|v| *v != b"null")
    }

    pub fn req<T: for<'d> Deserialize<'d>>(&self, k: &str) -> Option<T> {
        serde_json::from_slice(self.raw(k)?).ok()
    }

    pub fn opt<T: for<'d> Deserialize<'d>>(&self, k: &str) -> Option<Option<T>> {
        match self.raw_opt(k) {
            None => Some(None),
            Some(v) => serde_json::from_slice(v).ok().map(Some),
        }
    }

    #[inline(never)]
    pub fn req_str(&self, k: &str) -> Option<String> {
        de_str(self.raw(k)?)
    }

    #[inline(never)]
    pub fn opt_str(&self, k: &str) -> Option<Option<String>> {
        match self.raw_opt(k) {
            None => Some(None),
            Some(v) => de_str(v).map(Some),
        }
    }

    #[inline(never)]
    pub fn req_account(&self, k: &str) -> Option<AccountId> {
        de_account(self.raw(k)?)
    }

    #[inline(never)]
    pub fn opt_account(&self, k: &str) -> Option<Option<AccountId>> {
        match self.raw_opt(k) {
            None => Some(None),
            Some(v) => de_account(v).map(Some),
        }
    }

    #[inline(never)]
    pub fn req_bool(&self, k: &str) -> Option<bool> {
        de_bool(self.raw(k)?)
    }

    #[inline(never)]
    pub fn opt_bool(&self, k: &str) -> Option<Option<bool>> {
        match self.raw_opt(k) {
            None => Some(None),
            Some(v) => de_bool(v).map(Some),
        }
    }

    #[inline(never)]
    pub fn bool_or(&self, k: &str, default: bool) -> Option<bool> {
        match self.raw(k) {
            None => Some(default),
            Some(v) => de_bool(v),
        }
    }

    #[inline(never)]
    pub fn req_u8(&self, k: &str) -> Option<u8> {
        de_u8(self.raw(k)?)
    }

    #[inline(never)]
    pub fn opt_u8(&self, k: &str) -> Option<Option<u8>> {
        match self.raw_opt(k) {
            None => Some(None),
            Some(v) => de_u8(v).map(Some),
        }
    }

    #[inline(never)]
    pub fn req_u16(&self, k: &str) -> Option<u16> {
        de_u16(self.raw(k)?)
    }

    #[inline(never)]
    pub fn opt_u16(&self, k: &str) -> Option<Option<u16>> {
        match self.raw_opt(k) {
            None => Some(None),
            Some(v) => de_u16(v).map(Some),
        }
    }

    #[inline(never)]
    pub fn opt_u32(&self, k: &str) -> Option<Option<u32>> {
        match self.raw_opt(k) {
            None => Some(None),
            Some(v) => de_u32(v).map(Some),
        }
    }

    #[inline(never)]
    pub fn req_u32(&self, k: &str) -> Option<u32> {
        de_u32(self.raw(k)?)
    }

    #[inline(never)]
    pub fn req_u64(&self, k: &str) -> Option<u64> {
        de_u64(self.raw(k)?)
    }

    #[inline(never)]
    pub fn req_u64_str(&self, k: &str) -> Option<u64> {
        de_u64_str(self.raw(k)?)
    }

    #[inline(never)]
    pub fn req_u128(&self, k: &str) -> Option<u128> {
        de_u128(self.raw(k)?)
    }

    #[inline(never)]
    pub fn opt_u128(&self, k: &str) -> Option<Option<u128>> {
        match self.raw_opt(k) {
            None => Some(None),
            Some(v) => de_u128(v).map(Some),
        }
    }

    #[inline(never)]
    pub fn req_vec_str(&self, k: &str) -> Option<Vec<String>> {
        de_vec_str(self.raw(k)?)
    }

    #[inline(never)]
    pub fn opt_vec_str(&self, k: &str) -> Option<Option<Vec<String>>> {
        match self.raw_opt(k) {
            None => Some(None),
            Some(v) => de_vec_str(v).map(Some),
        }
    }

    #[inline(never)]
    pub fn req_vec_u32(&self, k: &str) -> Option<Vec<u32>> {
        de_vec_u32(self.raw(k)?)
    }
}

#[inline(never)]
fn bad_json() -> ! {
    near_sdk::env::panic_str("Failed to deserialize input from JSON.")
}

#[inline(never)]
fn bad_missing(k: &str) -> ! {
    near_sdk::env::panic_str(&format!("Failed to deserialize input from JSON. missing field `{k}`"))
}

#[inline(never)]
fn bad_err(e: serde_json::Error) -> ! {
    near_sdk::env::panic_str(&format!("Failed to deserialize input from JSON. {e}"))
}

struct FieldSpan {
    ks: usize,
    ke: usize,
    vs: usize,
    ve: usize,
    esc: bool,
}

pub struct Input {
    raw: Vec<u8>,
    fields: Vec<FieldSpan>,
    used: u64,
    used_extra: Vec<bool>,
}

#[inline(never)]
fn scan_input(b: &[u8]) -> Option<Vec<FieldSpan>> {
    let t = trim(b);
    if !t.starts_with(b"{") || !t.ends_with(b"}") {
        return None;
    }
    let base = t.as_ptr() as usize - b.as_ptr() as usize;
    let mut out: Vec<FieldSpan> = Vec::with_capacity(8);
    let mut i = skip_ws(t, 1);
    if i < t.len() && t[i] == b'}' {
        return (i + 1 == t.len()).then_some(out);
    }
    while i < t.len() {
        let ks = skip_ws(t, i);
        if ks >= t.len() || t[ks] != b'"' {
            return None;
        }
        let ke = skip_str(t, ks)?;
        let inner = &t[ks + 1..ke - 1];
        let esc = inner.contains(&b'\\') || inner.iter().any(|&c| c < 0x20);
        let (fks, fke, dup) = if !esc {
            let key_s = std::str::from_utf8(inner).ok()?;
            let d = out.iter().any(|f| {
                if !f.esc {
                    &b[f.ks..f.ke] == inner
                } else {
                    serde_json::from_slice::<String>(&b[f.ks..f.ke]).ok().as_deref() == Some(key_s)
                }
            });
            (base + ks + 1, base + ke - 1, d)
        } else {
            let decoded = serde_json::from_slice::<String>(&t[ks..ke]).ok()?;
            let d = out.iter().any(|f| {
                if !f.esc {
                    &b[f.ks..f.ke] == decoded.as_bytes()
                } else {
                    serde_json::from_slice::<String>(&b[f.ks..f.ke]).ok().as_deref() == Some(decoded.as_str())
                }
            });
            (base + ks, base + ke, d)
        };
        if dup {
            return None;
        }
        let mut c = skip_ws(t, ke);
        if c >= t.len() || t[c] != b':' {
            return None;
        }
        c += 1;
        let vs = skip_ws(t, c);
        let ve = skip_val(t, vs)?;
        out.push(FieldSpan { ks: fks, ke: fke, vs: base + vs, ve: base + ve, esc });
        i = skip_ws(t, ve);
        if i < t.len() && t[i] == b',' {
            i += 1;
        } else if i < t.len() && t[i] == b'}' {
            if i + 1 != t.len() {
                return None;
            }
            break;
        } else {
            return None;
        }
    }
    Some(out)
}

impl Input {
    #[inline(never)]
    pub fn read() -> Self {
        let raw = near_sdk::env::input().unwrap_or_default();
        let Some(fields) = scan_input(&raw) else {
            bad_json();
        };
        let n = fields.len();
        Self { raw, fields, used: 0, used_extra: if n > 64 { vec![false; n - 64] } else { vec![] } }
    }

    #[inline]
    fn take(&mut self, k: &str) -> Option<(usize, usize)> {
        let kb = k.as_bytes();
        for (idx, f) in self.fields.iter().enumerate() {
            let matched = if !f.esc {
                &self.raw[f.ks..f.ke] == kb
            } else {
                serde_json::from_slice::<String>(&self.raw[f.ks..f.ke]).ok().as_deref() == Some(k)
            };
            if matched {
                if idx < 64 {
                    self.used |= 1u64 << idx;
                } else {
                    self.used_extra[idx - 64] = true;
                }
                return Some((f.vs, f.ve));
            }
        }
        None
    }

    #[inline]
    fn req_span(&mut self, k: &str) -> (usize, usize) {
        self.take(k).unwrap_or_else(|| bad_missing(k))
    }

    #[inline]
    fn opt_span(&mut self, k: &str) -> Option<(usize, usize)> {
        let (vs, ve) = self.take(k)?;
        (&self.raw[vs..ve] != b"null").then_some((vs, ve))
    }

    pub fn req<T: for<'d> Deserialize<'d>>(&mut self, k: &str) -> T {
        let (vs, ve) = self.req_span(k);
        match serde_json::from_slice(&self.raw[vs..ve]) {
            Ok(v) => v,
            Err(e) => bad_err(e),
        }
    }

    pub fn opt<T: for<'d> Deserialize<'d>>(&mut self, k: &str) -> Option<T> {
        self.opt_span(k).map(|(vs, ve)| match serde_json::from_slice(&self.raw[vs..ve]) {
            Ok(x) => x,
            Err(e) => bad_err(e),
        })
    }

    pub fn get<T: JsonArg>(&mut self, k: &str) -> T {
        T::from_input(self, k)
    }

    #[inline(never)]
    pub fn finish(self) {
        let n = self.fields.len();
        if n <= 64 && self.used.count_ones() as usize == n {
            return;
        }
        for (idx, f) in self.fields.iter().enumerate() {
            let is_used = if idx < 64 { self.used & (1u64 << idx) != 0 } else { self.used_extra[idx - 64] };
            if !is_used && !syntax_ok(&self.raw[f.vs..f.ve]) {
                bad_json();
            }
        }
    }
}

pub trait JsonArg: Sized {
    fn from_input(i: &mut Input, k: &str) -> Self;
}

#[macro_export]
macro_rules! impl_json_arg {
    ($($ty:ty),* $(,)?) => {
        $(
            impl $crate::json::JsonArg for $ty {
                #[inline(never)]
                fn from_input(i: &mut $crate::json::Input, k: &str) -> Self {
                    i.req(k)
                }
            }
            impl $crate::json::JsonArg for Option<$ty> {
                #[inline(never)]
                fn from_input(i: &mut $crate::json::Input, k: &str) -> Self {
                    i.opt(k)
                }
            }
        )*
    };
}

impl_json_arg!(
    AccountId,
    String,
    U128,
    U64,
    u64,
    u32,
    u16,
    u8,
    bool,
    PublicKey,
    Base58CryptoHash,
    Vec<AccountId>,
    Vec<String>,
    Vec<PublicKey>,
    Vec<(AccountId, U128)>,
);

#[cfg(test)]
mod tests {
    use super::{de_account, de_bool, de_str, de_u128, de_u64, de_u8, de_vec_str, Input};
    use near_sdk::json_types::U128;
    use near_sdk::test_utils::VMContextBuilder;
    use near_sdk::{testing_env, AccountId};

    fn with_input(raw: &[u8]) {
        let mut ctx = VMContextBuilder::new().build();
        ctx.input = std::rc::Rc::from(raw);
        testing_env!(ctx);
    }

    #[test]
    fn input_reads_scalars_options_tuples_and_escaped_keys() {
        with_input(
            br#"{
                "\u0074o": "bob.near",
                "amount": "42",
                "keep": null,
                "items": [["wrap.near", "7"]],
                "extra_ignored": {"nested": [1, 2, 3]}
            }"#,
        );
        let mut i = Input::read();
        let to: AccountId = i.get("to");
        let amount: U128 = i.get("amount");
        let keep: Option<U128> = i.get("keep");
        let absent: Option<u32> = i.get("absent");
        let items: Vec<(AccountId, U128)> = i.get("items");
        i.finish();
        assert_eq!(to.as_str(), "bob.near");
        assert_eq!(amount.0, 42);
        assert_eq!(keep, None);
        assert_eq!(absent, None);
        assert_eq!(items, vec![("wrap.near".parse().unwrap(), U128(7))]);
    }

    #[test]
    #[should_panic(expected = "Failed to deserialize input from JSON. missing field `to`")]
    fn input_rejects_missing_required_field_with_near_sdk_message() {
        with_input(br#"{"amount":"1"}"#);
        let mut i = Input::read();
        let _: AccountId = i.get("to");
    }

    #[test]
    #[should_panic(expected = "Failed to deserialize input from JSON. invalid type: null")]
    fn input_rejects_null_for_required_field() {
        with_input(br#"{"to":null}"#);
        let mut i = Input::read();
        let _: AccountId = i.get("to");
    }

    #[test]
    #[should_panic(expected = "unknown variant `FundAutomationGas`")]
    fn input_preserves_serde_error_details_for_unknown_variant() {
        with_input(br#"{"kind":"FundAutomationGas"}"#);
        let mut i = Input::read();
        let _: crate::KeyKind = i.get("kind");
    }

    #[test]
    #[should_panic(expected = "Failed to deserialize input from JSON.")]
    fn input_rejects_empty_bytes() {
        with_input(b"");
        let _ = Input::read();
    }

    #[test]
    #[should_panic(expected = "Failed to deserialize input from JSON.")]
    fn input_rejects_non_object_json() {
        with_input(b"[]");
        let _ = Input::read();
    }

    #[test]
    #[should_panic(expected = "Failed to deserialize input from JSON.")]
    fn input_rejects_duplicate_keys() {
        with_input(br#"{"a":1,"a":2}"#);
        let _ = Input::read();
    }

    #[test]
    #[should_panic(expected = "Failed to deserialize input from JSON.")]
    fn input_rejects_trailing_garbage_after_brace() {
        with_input(br#"{"to":"bob.near"} extra }"#);
        let _ = Input::read();
    }

    #[test]
    #[should_panic(expected = "Failed to deserialize input from JSON.")]
    fn input_rejects_malformed_unused_field() {
        with_input(br#"{"to":"bob.near","unused":[1,2,]}"#);
        let mut i = Input::read();
        let _: AccountId = i.get("to");
        i.finish();
    }

    #[test]
    #[should_panic(expected = "Failed to deserialize input from JSON.")]
    fn input_rejects_unclosed_nested_string() {
        with_input(br#"{"to":"bob.near","unused":{"x":"unclosed}"}"#);
        let _ = Input::read();
    }

    #[test]
    fn de_helpers_match_json_rules() {
        assert_eq!(de_bool(b" true "), Some(true));
        assert_eq!(de_bool(b"false"), Some(false));
        assert_eq!(de_bool(b"1"), None);
        assert_eq!(de_u64(b"0"), Some(0));
        assert_eq!(de_u64(b" 42 "), Some(42));
        assert_eq!(de_u64(b"01"), None);
        assert_eq!(de_u64(b"-1"), None);
        assert_eq!(de_u8(b"255"), Some(255));
        assert_eq!(de_u8(b"256"), None);
        assert_eq!(de_u128(br#""123456""#), Some(123456));
        assert_eq!(de_u128(b"123"), None);
        assert_eq!(de_u128(br#""\u0034\u0032""#), Some(42));
        assert_eq!(de_str(br#""a\"b""#), Some("a\"b".to_string()));
        assert_eq!(de_str(br#""a"b""#), None);
        assert_eq!(de_account(br#""bob.near""#).unwrap().as_str(), "bob.near");
        assert_eq!(de_account(br#""\u0062ob.near""#).unwrap().as_str(), "bob.near");
        assert_eq!(de_vec_str(br#"["p1","p2"]"#), Some(vec!["p1".into(), "p2".into()]));
        assert_eq!(de_vec_str(br#"["p1",]"#), None);
    }
}
