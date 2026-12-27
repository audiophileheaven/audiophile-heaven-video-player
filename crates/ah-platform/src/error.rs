// SPDX-License-Identifier: MPL-2.0
use std::fmt;
use std::io;

/// Why the system did not do it.
#[derive(Debug)]
pub enum Error {
    /// This system can't do it, or its half isn't written yet: nothing was done. What was asked, in a few words.
    NotHere(&'static str),
    /// The operating system refused, in its own words.
    Io(io::Error),
    /// The desktop refused, or nothing answered.
    Desktop(String),
}

/// The crate's result.
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// This system has no such thing (yet): asking again will not help.
    pub fn is_not_here(&self) -> bool {
        match self {
            Error::NotHere(_) => true,
            Error::Io(e) => e.kind() == io::ErrorKind::Unsupported,
            Error::Desktop(_) => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotHere(what) => write!(f, "{what}: not available on this system yet"),
            Error::Io(e) => e.fmt(f),
            Error::Desktop(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Io(e)
    }
}

impl From<Error> for io::Error {
    fn from(e: Error) -> io::Error {
        match e {
            Error::Io(e) => e,
            Error::NotHere(_) => io::Error::new(io::ErrorKind::Unsupported, e.to_string()),
            Error::Desktop(why) => io::Error::other(why),
        }
    }
}
