//! Rust v0 symbols: where the crate hashes and the back references are.
use crate::re;

/// Why a symbol is not understood, and where.
pub type Unknown = String;

const DIGITS: &[u8; 62] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
const BASIC: &[u8] = b"abcdefhijlmnopstuvxyz";

/// A `<base-62-number>` without its `_`: nothing is 0, otherwise the value of the digits, plus 1.
fn number(digits: &str) -> Result<u128, Unknown> {
    if digits.is_empty() {
        return Ok(0);
    }
    let value = digits.bytes().try_fold(0_u128, |value, byte| {
        let digit = DIGITS.iter().position(|own| *own == byte)?;
        value
            .checked_mul(62)?
            .checked_add(u128::try_from(digit).ok()?)
    });
    let value = value.and_then(|value| value.checked_add(1));
    value.ok_or_else(|| format!("base 62 number {digits}"))
}

fn digits(number: u128) -> String {
    let Some(mut left) = number.checked_sub(1) else {
        return String::new();
    };
    let mut out = Vec::new();
    loop {
        out.push(char::from(DIGITS[(left % 62) as usize]));
        if left < 62 {
            return out.iter().rev().collect();
        }
        left /= 62;
    }
}

/// The hash of a crate as its codegen unit writes it, from its disambiguator, and back.
fn to_hex(own: &str) -> Result<String, Unknown> {
    Ok(format!("{:x}", number(own)? + 1))
}

fn from_hex(hex: &str) -> Result<String, Unknown> {
    let value = u128::from_str_radix(hex, 16).ok();
    let value = value.and_then(|value| value.checked_sub(1));
    value.map(digits).ok_or_else(|| format!("hash {hex}"))
}

/// A crate that a symbol names with its hash.
struct Crate<'a> {
    at: usize,
    end: usize,
    digits: &'a str,
    name: &'a str,
}

struct Backref {
    at: usize,
    end: usize,
    target: usize,
}

/// Reads what follows `_R`: back references count from there.
struct Parser<'a> {
    text: &'a str,
    at: usize,
    crates: Vec<Crate<'a>>,
    backrefs: Vec<Backref>,
}

type Step = Result<(), Unknown>;

impl<'a> Parser<'a> {
    fn read(text: &'a str) -> Result<Self, Unknown> {
        if !text.is_ascii() {
            return Err("not ASCII".into());
        }
        let mut own = Self {
            text,
            at: 0,
            crates: vec![],
            backrefs: vec![],
        };
        own.path()?;
        // The crate that instantiated a generic function, then at most a suffix that LLVM or the
        // linker added.
        if own.more() {
            own.path()?;
        }
        if own.more() {
            return own.fail("trailing text");
        }
        Ok(own)
    }

    fn more(&self) -> bool {
        !matches!(self.peek(), None | Some(b'.' | b'$'))
    }

    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn fail<T>(&self, what: &str) -> Result<T, Unknown> {
        Err(format!("{what} at {}", self.at))
    }

    fn takes(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        self.at += usize::from(found);
        found
    }

    fn digits(&mut self) -> Result<&'a str, Unknown> {
        let from = self.at;
        while self.peek().is_some_and(|byte| byte.is_ascii_alphanumeric()) {
            self.at += 1;
        }
        let found = &self.text[from..self.at];
        if !self.takes(b'_') {
            return self.fail("base 62");
        }
        Ok(found)
    }

    fn backref(&mut self) -> Step {
        let at = self.at;
        self.at += 1;
        let target = usize::try_from(number(self.digits()?)?).ok();
        let Some(target) = target.filter(|target| *target < at) else {
            return self.fail("back reference forward");
        };
        let end = self.at;
        self.backrefs.push(Backref { at, end, target });
        Ok(())
    }

    /// Where a disambiguator is, its digits, and its end.
    fn disambiguator(&mut self) -> Result<Option<(usize, &'a str, usize)>, Unknown> {
        let at = self.at;
        if !self.takes(b's') {
            return Ok(None);
        }
        let digits = self.digits()?;
        Ok(Some((at, digits, self.at)))
    }

    fn name(&mut self) -> Result<&'a str, Unknown> {
        self.takes(b'u');
        let from = self.at;
        // A 0 alone is an empty name, of a closure: no other length starts with it.
        if !self.takes(b'0') {
            while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                self.at += 1;
            }
        }
        let Ok(length) = self.text[from..self.at].parse::<usize>() else {
            return self.fail("identifier length");
        };
        self.takes(b'_');
        let name = self.at.checked_add(length);
        let Some(name) = name.and_then(|end| self.text.get(self.at..end)) else {
            return self.fail("identifier bytes");
        };
        self.at += length;
        Ok(name)
    }

    fn lifetime(&mut self) -> Step {
        self.at += 1;
        self.digits().map(drop)
    }

    fn list(&mut self, what: &str, item: fn(&mut Self) -> Step) -> Step {
        while !self.takes(b'E') {
            if self.peek().is_none() {
                return self.fail(what);
            }
            item(self)?;
        }
        Ok(())
    }

    fn argument(&mut self) -> Step {
        match self.peek() {
            Some(b'L') => self.lifetime(),
            Some(b'K') => {
                self.at += 1;
                self.constant()
            }
            _ => self.kind(),
        }
    }

    fn bound(&mut self) -> Step {
        self.path()?;
        while self.takes(b'p') {
            self.name()?;
            self.kind()?;
        }
        Ok(())
    }

    fn field(&mut self) -> Step {
        self.disambiguator()?;
        self.name()?;
        self.constant()
    }

    fn path(&mut self) -> Step {
        let Some(tag) = self.peek() else {
            return self.fail("path end");
        };
        if tag == b'B' {
            return self.backref();
        }
        self.at += 1;
        match tag {
            b'C' => {
                let own = self.disambiguator()?;
                let name = self.name()?;
                if let Some((at, digits, end)) = own {
                    self.crates.push(Crate {
                        at,
                        end,
                        digits,
                        name,
                    });
                }
                Ok(())
            }
            b'M' | b'X' => {
                self.disambiguator()?;
                self.path()?;
                self.kind()?;
                if tag == b'X' { self.path() } else { Ok(()) }
            }
            b'Y' => {
                self.kind()?;
                self.path()
            }
            b'N' => {
                self.at += 1;
                self.path()?;
                self.disambiguator()?;
                self.name().map(drop)
            }
            b'I' => {
                self.path()?;
                self.list("generic arguments", Self::argument)
            }
            _ => self.fail("path"),
        }
    }

    /// A type.
    fn kind(&mut self) -> Step {
        let Some(tag) = self.peek() else {
            return self.fail("type end");
        };
        match tag {
            b'B' => return self.backref(),
            b'C' | b'M' | b'X' | b'Y' | b'N' | b'I' => return self.path(),
            _ => self.at += 1,
        }
        match tag {
            b'A' => {
                self.kind()?;
                self.constant()
            }
            b'S' | b'P' | b'O' => self.kind(),
            b'T' => self.list("tuple", Self::kind),
            b'R' | b'Q' => {
                if self.peek() == Some(b'L') {
                    self.lifetime()?;
                }
                self.kind()
            }
            b'F' => {
                self.binder()?;
                self.takes(b'U');
                if self.takes(b'K') && !self.takes(b'C') {
                    self.name()?;
                }
                self.list("fn arguments", Self::kind)?;
                self.kind()
            }
            b'D' => {
                self.binder()?;
                self.list("dyn bounds", Self::bound)?;
                if self.peek() != Some(b'L') {
                    return self.fail("dyn lifetime");
                }
                self.lifetime()
            }
            _ if BASIC.contains(&tag) => Ok(()),
            _ => self.fail("type"),
        }
    }

    fn binder(&mut self) -> Step {
        if self.peek() == Some(b'G') {
            self.lifetime()
        } else {
            Ok(())
        }
    }

    fn constant(&mut self) -> Step {
        let Some(tag) = self.peek() else {
            return self.fail("const end");
        };
        if tag == b'B' {
            return self.backref();
        }
        self.at += 1;
        match tag {
            b'p' => Ok(()),
            b'R' | b'Q' => self.constant(),
            b'A' | b'T' => self.list("const list", Self::constant),
            b'V' => {
                self.path()?;
                match self.peek() {
                    Some(b'U') => {
                        self.at += 1;
                        Ok(())
                    }
                    Some(b'T') => {
                        self.at += 1;
                        self.list("const fields", Self::constant)
                    }
                    Some(b'S') => {
                        self.at += 1;
                        self.list("const fields", Self::field)
                    }
                    _ => self.fail("const adt"),
                }
            }
            _ if BASIC.contains(&tag) => {
                self.takes(b'n');
                while matches!(self.peek(), Some(b'0'..=b'9' | b'a'..=b'f')) {
                    self.at += 1;
                }
                if self.takes(b'_') {
                    Ok(())
                } else {
                    self.fail("const digits")
                }
            }
            _ => self.fail("const"),
        }
    }
}

/// Gives the new digits of a crate from its name and its old ones, or nothing when it stays.
pub type Rename<'a> = &'a dyn Fn(&str, &str) -> Option<String>;

fn rename_symbol(symbol: &str, rename: Rename) -> Result<String, Unknown> {
    let Some(text) = symbol.strip_prefix("_R") else {
        return Ok(symbol.into());
    };
    let parsed = Parser::read(text)?;
    enum Edit {
        Crate(String),
        Back(usize),
    }
    let crates = parsed.crates.iter().filter_map(|own| {
        let to = rename(own.name, own.digits).filter(|to| to != own.digits)?;
        Some((own.at, own.end, Edit::Crate(format!("s{to}_"))))
    });
    let mut edits = crates.collect::<Vec<_>>();
    if edits.is_empty() {
        return Ok(symbol.into());
    }
    let backrefs = parsed.backrefs.iter();
    edits.extend(backrefs.map(|own| (own.at, own.end, Edit::Back(own.target))));
    edits.sort_by_key(|(at, ..)| *at);
    let (mut out, mut from) = (String::new(), 0);
    // From this old offset on, the new one.
    let mut moved = vec![(0, 0)];
    for (at, end, edit) in edits {
        out.push_str(&text[from..at]);
        match edit {
            Edit::Crate(text) => out.push_str(&text),
            // It names where what it repeats is, which moved with what changed before it.
            Edit::Back(target) => {
                let last = moved.iter().take_while(|(old, _)| *old <= target).last();
                let (old, new) = last.copied().unwrap_or_default();
                let target = (new + target - old) as u128;
                out.push_str(&format!("B{}_", digits(target)));
            }
        }
        from = end;
        moved.push((end, out.len()));
    }
    out.push_str(&text[from..]);
    Ok(format!("_R{out}"))
}

/// The crate of a codegen unit's name, its hash in hexadecimal, and the rest.
fn unit(name: &str) -> Option<(&str, &str, &str)> {
    let own = re!(r"^(.*)\.([0-9a-f]{1,16})(-cgu\.\d+)$").captures(name)?;
    Some((
        own.get(1)?.as_str(),
        own.get(2)?.as_str(),
        own.get(3)?.as_str(),
    ))
}

/// Renames the crates of a profile name: a symbol, or `<codegen unit>;<symbol>` for a function
/// local to its crate.
pub fn rename(name: &str, rename: Rename) -> Result<String, Unknown> {
    let Some((own, symbol)) = name.split_once(';') else {
        return rename_symbol(name, rename);
    };
    let to = match unit(own) {
        Some((found, hex, _)) => rename(found, &from_hex(hex)?),
        None => None,
    };
    let own = match (unit(own), to) {
        (Some((found, _, rest)), Some(to)) => format!("{found}.{}{rest}", to_hex(&to)?),
        _ => own.into(),
    };
    Ok(format!("{own};{}", rename_symbol(symbol, rename)?))
}

/// Every crate that a profile name mentions with a hash, and the digits of it.
pub fn crates(name: &str) -> Result<Vec<(String, String)>, Unknown> {
    let (own, symbol) = name.split_once(';').unwrap_or(("", name));
    let mut found = Vec::new();
    if let Some((own, hex, _)) = unit(own) {
        found.push((own.to_owned(), from_hex(hex)?));
    }
    if let Some(text) = symbol.strip_prefix("_R") {
        let parsed = Parser::read(text)?;
        let crates = parsed.crates.iter();
        found.extend(crates.map(|own| (own.name.to_owned(), own.digits.to_owned())));
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_go_both_ways() -> Step {
        for value in [0, 1, 2, 62, 63, 64, 3844, u128::from(u64::MAX)] {
            assert_eq!(number(&digits(value)), Ok(value));
        }
        assert_eq!(to_hex("").as_deref(), Ok("1"));
        assert_eq!(from_hex(&to_hex("aZ9")?).as_deref(), Ok("aZ9"));
        assert!(from_hex("0").is_err());
        Ok(())
    }

    #[test]
    fn a_new_hash_moves_the_references_after_it() -> Step {
        // `<one::A as two::B<one::A>>::f`, the second `one::A` being a reference to the first.
        let name = "_RNvXCs1_3oneNtB2_1AINtCs2_3two1BBb_E1f";
        let seen = crates(name)?;
        assert_eq!(
            seen,
            [("one".into(), "1".into()), ("two".into(), "2".into())]
        );
        let new = rename(name, &|own, _| (own == "one").then(|| "zzzz".into()))?;
        assert_eq!(new, "_RNvXCszzzz_3oneNtB2_1AINtCs2_3two1BBe_E1f");
        let back = rename(&new, &|own, _| (own == "one").then(|| "1".into()))?;
        assert_eq!(back, name);
        let local = format!("one.{}-cgu.3;{name}", to_hex("1")?);
        let new = rename(&local, &|own, _| (own == "one").then(|| "2".into()))?;
        assert!(new.starts_with(&format!("one.{}-cgu.3;_RNvXCs2_", to_hex("2")?)));
        Ok(())
    }

    #[test]
    fn what_is_not_a_symbol_stays_or_is_refused() {
        assert_eq!(rename("main", &|_, _| None).as_deref(), Ok("main"));
        assert!(crates("_RQ").is_err());
        assert!(crates("_RNvC3one1f!").is_err());
    }
}
