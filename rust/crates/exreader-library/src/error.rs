// SPDX-License-Identifier: MIT

use std::fmt::Display;

use exreader_core::error::{Error, Status};

pub(crate) fn argument(message: impl Into<String>) -> Error {
    Error::new(Status::Argument, message)
}

pub(crate) fn limit(message: impl Into<String>) -> Error {
    Error::new(Status::Limit, message)
}

pub(crate) fn encoding(message: impl Into<String>) -> Error {
    Error::new(Status::Encoding, message)
}

pub(crate) fn format_error(message: impl Into<String>) -> Error {
    Error::new(Status::Format, message)
}

pub(crate) fn unsupported(message: impl Into<String>) -> Error {
    Error::new(Status::Unsupported, message)
}

pub(crate) fn database(message: impl Display) -> Error {
    Error::new(Status::Database, message.to_string())
}

pub(crate) fn database_message(message: impl Into<String>) -> Error {
    Error::new(Status::Database, message)
}
