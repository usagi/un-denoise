//! What the service and the process that passes the mouth on tell each other.
use crate::Mouth;

/// One of these goes to its input every 20 ms. It ends once its input closes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shape {
    /// The user has muted the voice. The mouth is at rest then.
    pub muted: bool,
    pub mouth: Mouth,
}
impl Shape {
    pub const SIZE: usize = 8;
    /// Begins every message, so that nonsense is noticed.
    const MARK: u8 = 0xA5;
    pub fn to_bytes(self) -> [u8; Self::SIZE] {
        let [a, i, u, e, o] = self.mouth.vowels;
        let all =
            [a, i, u, e, o, self.mouth.closed].map(|x| (x.clamp(0., 1.) * 255.).round() as u8);
        let [a, i, u, e, o, closed] = all;
        [Self::MARK, self.muted.into(), a, i, u, e, o, closed]
    }
    pub fn from_bytes(b: [u8; Self::SIZE]) -> Option<Self> {
        let [mark, muted, vowels @ .., closed] = b;
        let one = |x: u8| f32::from(x) / 255.;
        (mark == Self::MARK && muted < 2).then(|| Self {
            muted: muted == 1,
            mouth: Mouth {
                vowels: vowels.map(one),
                closed: one(closed),
            },
        })
    }
}

/// One line of its output, whenever something changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Say {
    /// Whether another program receives the mouth now.
    Ready { heard: bool },
    /// It ends after this.
    Trouble { detail: String },
}
impl Say {
    pub fn to_line(&self) -> String {
        match self {
            Self::Ready { heard: true } => "heard".into(),
            Self::Ready { heard: false } => "alone".into(),
            Self::Trouble { detail } => format!("trouble {}", detail.replace(['\r', '\n'], " ")),
        }
    }
    pub fn from_line(line: &str) -> Option<Self> {
        let line = line.trim_end();
        match line {
            "heard" => Some(Self::Ready { heard: true }),
            "alone" => Some(Self::Ready { heard: false }),
            _ => line.strip_prefix("trouble ").map(|detail| Self::Trouble {
                detail: detail.into(),
            }),
        }
    }
}

#[test]
fn both_sides_understand_each_other() {
    let shape = Shape {
        muted: false,
        mouth: Mouth {
            vowels: [1., 0., 0.2, 0., 0.4],
            closed: 0.6,
        },
    };
    let bytes = shape.to_bytes();
    assert_eq!(Shape::from_bytes(bytes), Some(shape));
    assert_eq!(Shape::from_bytes([0; 8]), None);
    for say in [
        Say::Ready { heard: true },
        Say::Ready { heard: false },
        Say::Trouble {
            detail: "no seat".into(),
        },
    ] {
        assert_eq!(Say::from_line(&say.to_line()), Some(say));
    }
    assert_eq!(Say::from_line("what"), None);
}
