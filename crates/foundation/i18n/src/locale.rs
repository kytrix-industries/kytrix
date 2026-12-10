use serde::{Deserialize, Serialize};

#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize,
)]
#[repr(u8)]
pub enum Locale {
    #[default]
    #[serde(rename = "en")]
    En = 0,
    #[serde(rename = "zh-CN")]
    ZhCn = 1,
}

impl Locale {
    pub const ALL: [Self; 2] = [Self::En, Self::ZhCn];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::ZhCn => "zh-CN",
        }
    }

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::ZhCn,
            _ => Self::En,
        }
    }

    pub fn parse(code: &str) -> Option<Self> {
        if code.eq_ignore_ascii_case("en") {
            Some(Self::En)
        } else if code.eq_ignore_ascii_case("zh-cn") {
            Some(Self::ZhCn)
        } else {
            None
        }
    }
}
