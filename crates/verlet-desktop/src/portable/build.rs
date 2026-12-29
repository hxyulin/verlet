//! Firmware builds run commands, so only the native desktop has them.
use super::Desk;

#[derive(Clone)]
pub enum Recipe {}

pub enum Form {}

impl Form {
    pub fn cancel(&self) -> bool {
        match *self {}
    }
}

impl Desk {
    pub fn open_build(&mut self) {}

    pub fn close_build(&mut self) {}
}
