//! The language of the computer.

use crate::text::lang::{self, Lang};

pub fn system() -> Lang {
    // Tests look for texts in one language, whatever the computer has.
    if cfg!(test) {
        return Lang::Russian;
    }
    lang::of_locale(&sys_locale::get_locale().unwrap_or_default())
}
