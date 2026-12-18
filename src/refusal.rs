//! Why what someone entered for a tenant can't be taken: one field of a form, for the form to show in its reader's
//! language.

use std::fmt;

/// Why a value entered for a tenant, or for one of its domains, can't be taken: which field, and why, as a key to
/// translate under `tenants.refused.<key>` and in English.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    /// The slug has fewer than 1 or more than 30 characters.
    SlugLength,
    /// The slug holds something other than a to z, 0 to 9 and `-`.
    SlugCharacters,
    /// The slug starts or ends with `-`, or has `--` as its third and fourth characters.
    SlugHyphens,
    /// The slug is reserved: by the package, the application, or a central host's first label.
    SlugReserved,
    /// The slug would make a database name longer than PostgreSQL keeps.
    SlugTooLong,
    /// A tenant has the slug already.
    SlugTaken,
    /// A run that stopped left a tenant of the slug half made.
    SlugHalfMade,
    /// The name is empty, looks empty, as one of only white space and braille pattern blanks (U+2800) does, or is
    /// longer than 255 characters.
    NameLength,
    /// The first administrator's address is no email address.
    AdminAddress,
    /// The domain is no host name.
    HostName,
    /// The domain is an IP address.
    HostAddress,
    /// The domain is one of the application's own hosts.
    HostCentral,
    /// The domain is under the tenants' subdomains.
    HostSubdomain,
    /// Another tenant proved the domain is theirs.
    HostTaken,
    /// The tenant claims the domain already.
    HostClaimed,
    /// The confirmation isn't the tenant's slug.
    Confirmation,
    /// The name holds a character that isn't shown as text: a control, a line break, a format character such as a
    /// right-to-left override, one for private use, or one shown as nothing, such as a Hangul filler.
    NameCharacters,
}

impl Refusal {
    /// The form's field it is about: `slug`, `name`, `admin`, `host` or `confirmation`.
    #[must_use]
    pub const fn field(self) -> &'static str {
        match self {
            Self::SlugLength
            | Self::SlugCharacters
            | Self::SlugHyphens
            | Self::SlugReserved
            | Self::SlugTooLong
            | Self::SlugTaken
            | Self::SlugHalfMade => "slug",
            Self::NameLength | Self::NameCharacters => "name",
            Self::AdminAddress => "admin",
            Self::HostName
            | Self::HostAddress
            | Self::HostCentral
            | Self::HostSubdomain
            | Self::HostTaken
            | Self::HostClaimed => "host",
            Self::Confirmation => "confirmation",
        }
    }

    /// The key to translate it under, such as `tenants.refused.slug_reserved`.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::SlugLength => "tenants.refused.slug_length",
            Self::SlugCharacters => "tenants.refused.slug_characters",
            Self::SlugHyphens => "tenants.refused.slug_hyphens",
            Self::SlugReserved => "tenants.refused.slug_reserved",
            Self::SlugTooLong => "tenants.refused.slug_too_long",
            Self::SlugTaken => "tenants.refused.slug_taken",
            Self::SlugHalfMade => "tenants.refused.slug_half_made",
            Self::NameLength => "tenants.refused.name_length",
            Self::NameCharacters => "tenants.refused.name_characters",
            Self::AdminAddress => "tenants.refused.admin_address",
            Self::HostName => "tenants.refused.host_name",
            Self::HostAddress => "tenants.refused.host_address",
            Self::HostCentral => "tenants.refused.host_central",
            Self::HostSubdomain => "tenants.refused.host_subdomain",
            Self::HostTaken => "tenants.refused.host_taken",
            Self::HostClaimed => "tenants.refused.host_claimed",
            Self::Confirmation => "tenants.refused.confirmation",
        }
    }

    /// In English, about `value`, what was entered.
    #[must_use]
    pub fn english(self, value: &str) -> String {
        match self {
            Self::SlugLength => format!("the slug `{value}` needs 1 to 30 characters"),
            Self::SlugCharacters => format!("the slug `{value}` may hold only a to z, 0 to 9 and `-`"),
            Self::SlugHyphens => format!(
                "the slug `{value}` can't start or end with `-`, or have `--` as its third and fourth characters"
            ),
            Self::SlugReserved => format!("the slug `{value}` is reserved"),
            Self::SlugTooLong => format!(
                "the slug `{value}` would make the database's name longer than PostgreSQL's 63 bytes: choose a \
                 shorter slug"
            ),
            Self::SlugTaken => format!("a tenant with the slug `{value}` exists already"),
            Self::SlugHalfMade => format!(
                "tenant `{value}` was left half made by a run that stopped: `tenants:discard {value}` removes it"
            ),
            Self::NameLength => "a tenant needs a name of 1 to 255 characters".to_owned(),
            Self::NameCharacters => {
                "a tenant's name can't hold characters that aren't shown as text, such as controls, line breaks or \
                 ones that turn the direction of the text"
                    .to_owned()
            }
            Self::AdminAddress => format!("`{value}` isn't an email address for the first administrator"),
            Self::HostName => format!("`{value}` is no host name, as in `shop.example.com`"),
            Self::HostAddress => format!("`{value}` is an IP address, not a host name"),
            Self::HostCentral => format!("`{value}` is one of the application's own hosts"),
            Self::HostSubdomain => {
                format!("`{value}` is under the tenants' subdomains, which only a new tenant gets")
            }
            Self::HostTaken => format!("`{value}` belongs to a tenant already"),
            Self::HostClaimed => format!("the tenant claims `{value}` already"),
            Self::Confirmation => format!("to delete tenant `{value}`, confirm with its slug `{value}`"),
        }
    }
}

/// A refusal and the value it refuses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Refused(pub(crate) Refusal, pub(crate) String);

impl Refused {
    pub(crate) fn new(refusal: Refusal, value: impl Into<String>) -> Self {
        Self(refusal, value.into())
    }

    /// As the error a function answers with: `422` with the English.
    pub(crate) fn into_error(self) -> laravel::Error {
        laravel::abort_with(422, self.0.english(&self.1))
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.key())
    }
}
