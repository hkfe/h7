//! The values of the classification keys (error codes spec 6.1), each with
//! the word the schema and plugin manifests write for it.

/// A value written as a word: what code that reads any of the keys needs.
pub trait Word: Copy + 'static {
    /// Every value, in the order the spec lists them.
    fn all() -> &'static [Self];
    /// The word the schema writes for it.
    fn word(self) -> &'static str;
    /// The value a word names; None for a word it does not know.
    fn from_word(word: &str) -> Option<Self>;
}

/// Declares an enum whose values are written as words: `as_str` gives the
/// word, `parse` reads it back and `ALL` lists every value in order.
macro_rules! words {
    (
        $(#[$meta:meta])*
        $name:ident {
            $($(#[$vmeta:meta])* $variant:ident = $word:literal,)+
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name {
            $($(#[$vmeta])* $variant,)+
        }

        impl $name {
            /// Every value, in the order the spec lists them.
            pub const ALL: &[Self] = &[$(Self::$variant,)+];

            /// The word the schema writes for it.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $word,)+
                }
            }

            /// The value a word names; None for a word it does not know.
            pub fn parse(word: &str) -> Option<Self> {
                match word {
                    $($word => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl Word for $name {
            fn all() -> &'static [Self] {
                Self::ALL
            }

            fn word(self) -> &'static str {
                self.as_str()
            }

            fn from_word(word: &str) -> Option<Self> {
                Self::parse(word)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

words! {
    /// What kind of failure a code is (spec 6.2). It decides how clients
    /// present it and the exit status.
    Class {
        /// The request is wrong: a bad argument, an unknown name.
        Input = "input",
        /// A grant, scope, consent, approval or pairing says no.
        Grant = "grant",
        /// H7's own settings or files are wrong.
        Config = "config",
        /// The machine or the install lacks something.
        Setup = "setup",
        /// A link, TLS, a remote host or the network failed.
        Network = "network",
        /// An agent CLI or model API failed, refused, or sent something H7 cannot read.
        Backend = "backend",
        /// A plugin's code or manifest is wrong.
        Plugin = "plugin",
        /// The target is not in a state that allows this.
        State = "state",
        /// A cap was hit: a budget, quota, size, queue or plan limit.
        Limit = "limit",
        /// Busy, a timeout, a restart in progress.
        Transient = "transient",
        /// A bug in H7.
        H7 = "h7",
        /// Not a failure: H7 tells the person something happened.
        Info = "info",
    }
}

words! {
    /// How bad a problem is (spec 6.3).
    Severity {
        Info = "info",
        Warn = "warn",
        Error = "error",
        /// The process or session cannot go on.
        Fatal = "fatal",
    }
}

words! {
    /// Who can fix a problem (spec 6.4).
    Fixer {
        /// The person using H7.
        Person = "person",
        /// The author of the plugin that sent the request or raised the error.
        Author = "author",
        /// H7's maintainers.
        H7 = "h7",
        /// Nobody: it heals itself. Written `none`.
        Nobody = "none",
    }
}

words! {
    /// Whether the same request may succeed later (spec 6.5).
    Retry {
        /// Retrying the same request fails again.
        No = "no",
        /// The same request may succeed later, unchanged.
        Yes = "yes",
        /// H7 already retries; a client must not add its own retry.
        Auto = "auto",
    }
}

words! {
    /// What of a problem may reach a window (spec 6.6).
    #[derive(Default)]
    Show {
        /// The filled message: the default.
        #[default]
        Message = "message",
        /// The title stands in for the message.
        Title = "title",
        /// Never a notice; a call that fails with it answers with the title.
        Log = "log",
    }
}

words! {
    /// How the SDK's link and attach loops treat a code (spec 6.5).
    Link {
        /// No redial with the same key and version gets better.
        Fatal = "fatal",
        /// The server refused a key it has not paired.
        Unpaired = "unpaired",
        /// No attach retry gets better, but the link may stay.
        Attach = "attach",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trips<T: Copy + PartialEq + std::fmt::Debug>(
        all: &[T],
        as_str: fn(T) -> &'static str,
        parse: fn(&str) -> Option<T>,
    ) {
        for v in all {
            assert_eq!(parse(as_str(*v)), Some(*v));
        }
        assert_eq!(parse("nope"), None);
    }

    #[test]
    fn every_word_reads_back_as_its_value() {
        round_trips(Class::ALL, Class::as_str, Class::parse);
        round_trips(Severity::ALL, Severity::as_str, Severity::parse);
        round_trips(Fixer::ALL, Fixer::as_str, Fixer::parse);
        round_trips(Retry::ALL, Retry::as_str, Retry::parse);
        round_trips(Show::ALL, Show::as_str, Show::parse);
        round_trips(Link::ALL, Link::as_str, Link::parse);
        assert_eq!(Class::ALL.len(), 12);
        assert_eq!(Fixer::Nobody.to_string(), "none");
        assert_eq!(Show::default(), Show::Message);
    }
}
