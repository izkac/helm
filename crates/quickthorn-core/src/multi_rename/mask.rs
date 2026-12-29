use std::fmt::Write as _;

use crate::find::{civil_from_days, ZoneRules};
use crate::LocalDate;

use super::image::ImageMetadata;

#[derive(Default)]
pub(super) struct Mask {
    parts: Vec<Part>,
    pub(super) uses_image: bool,
    pub(super) uses_modified: bool,
}

enum Part {
    Literal(String),
    Text(Text, Slice),
    Counter,
    Modified(DatePart),
    Image(ImagePart),
}

#[derive(Clone, Copy)]
enum Text {
    Name,
    Extension,
    Parent,
}

#[derive(Clone, Copy)]
enum Slice {
    Whole,
    Range { skip: usize, take: usize },
    Last(usize),
}

#[derive(Clone, Copy)]
enum DatePart {
    Year,
    Month,
    Day,
    Hour,
    Minute,
    Second,
    Date,
    Time,
}

#[derive(Clone, Copy)]
enum ImagePart {
    Date,
    Ymd,
    Width,
    Height,
    Camera,
}

#[derive(Clone, Copy)]
pub(crate) struct Modified {
    date: LocalDate,
    hour: i64,
    minute: i64,
    second: i64,
}

impl Modified {
    pub(crate) fn at(seconds: i64, zone: &dyn ZoneRules) -> Option<Self> {
        let local = seconds.checked_add(i64::from(zone.utc_offset_seconds(seconds)?))?;
        let (year, month, day) = civil_from_days(local.div_euclid(86_400));
        let time = local.rem_euclid(86_400);
        Some(Self {
            date: LocalDate::new(
                year.try_into().ok()?,
                month.try_into().ok()?,
                day.try_into().ok()?,
            )
            .ok()?,
            hour: time / 3_600,
            minute: time / 60 % 60,
            second: time % 60,
        })
    }

    fn append(self, part: DatePart, out: &mut String) {
        let (y, m, d) = (self.date.year(), self.date.month(), self.date.day());
        let (hour, minute, second) = (self.hour, self.minute, self.second);
        let _ = match part {
            DatePart::Year => write!(out, "{y:04}"),
            DatePart::Month => write!(out, "{m:02}"),
            DatePart::Day => write!(out, "{d:02}"),
            DatePart::Hour => write!(out, "{hour:02}"),
            DatePart::Minute => write!(out, "{minute:02}"),
            DatePart::Second => write!(out, "{second:02}"),
            DatePart::Date => write!(out, "{y:04}{m:02}{d:02}"),
            DatePart::Time => write!(out, "{hour:02}{minute:02}{second:02}"),
        };
    }
}

impl Mask {
    pub(super) fn compile(mask: &str) -> Result<Self, String> {
        let mut compiled = Self::default();
        let mut cursor = 0;
        let mut literal_start = 0;
        while let Some(open) = mask[cursor..].find('[').map(|offset| cursor + offset) {
            let after_open = open + 1;
            let Some(delimiter) = mask[after_open..]
                .find(['[', ']'])
                .map(|offset| after_open + offset)
            else {
                break;
            };
            if mask.as_bytes()[delimiter] == b'[' {
                cursor = delimiter;
                continue;
            }
            cursor = delimiter + 1;
            if let Some(part) = Part::parse(&mask[after_open..delimiter])? {
                if open > literal_start {
                    compiled
                        .parts
                        .push(Part::Literal(mask[literal_start..open].to_owned()));
                }
                compiled.uses_image |= matches!(part, Part::Image(_));
                compiled.uses_modified |= matches!(part, Part::Modified(_));
                compiled.parts.push(part);
                literal_start = cursor;
            }
        }
        if literal_start < mask.len() {
            compiled
                .parts
                .push(Part::Literal(mask[literal_start..].to_owned()));
        }
        Ok(compiled)
    }

    pub(super) fn expand(
        &self,
        source: &str,
        parent: &str,
        counter: &str,
        modified: Option<Modified>,
        image: Option<&ImageMetadata>,
    ) -> (String, bool) {
        if self.parts.is_empty() {
            return (source.to_owned(), false);
        }
        let (stem, extension) = super::split_extension(source);
        let mut out = String::new();
        let mut missing_image_fields = false;
        for part in &self.parts {
            match part {
                Part::Literal(text) => out.push_str(text),
                Part::Counter => out.push_str(counter),
                Part::Text(text, slice) => {
                    let value = match text {
                        Text::Name => stem,
                        Text::Extension => extension,
                        Text::Parent => parent,
                    };
                    if value.is_empty()
                        && matches!((text, slice), (Text::Extension, Slice::Whole))
                        && out.ends_with('.')
                    {
                        out.pop();
                    } else {
                        slice.append(value, &mut out);
                    }
                }
                Part::Modified(part) => {
                    if let Some(time) = modified {
                        time.append(*part, &mut out);
                    }
                }
                Part::Image(part) => {
                    if let Some(image) = image {
                        missing_image_fields |= !part.append(image, &mut out);
                    }
                }
            }
        }
        (out, missing_image_fields)
    }
}

impl Part {
    fn parse(token: &str) -> Result<Option<Self>, String> {
        let part = match token {
            "C" => Self::Counter,
            "Y" => Self::Modified(DatePart::Year),
            "M" => Self::Modified(DatePart::Month),
            "D" => Self::Modified(DatePart::Day),
            "h" => Self::Modified(DatePart::Hour),
            "m" => Self::Modified(DatePart::Minute),
            "s" => Self::Modified(DatePart::Second),
            "YMD" => Self::Modified(DatePart::Date),
            "hms" => Self::Modified(DatePart::Time),
            "exif.date" => Self::Image(ImagePart::Date),
            "exif.ymd" => Self::Image(ImagePart::Ymd),
            "exif.width" => Self::Image(ImagePart::Width),
            "exif.height" => Self::Image(ImagePart::Height),
            "exif.camera" => Self::Image(ImagePart::Camera),
            _ => {
                let Some((field, suffix)) = Text::parse(token) else {
                    return Ok(None);
                };
                let slice = Slice::parse(suffix).ok_or_else(|| {
                    format!("invalid slice [{token}]: use a positive start-end, start-, or -length")
                })?;
                Self::Text(field, slice)
            }
        };
        Ok(Some(part))
    }
}

impl Text {
    fn parse(token: &str) -> Option<(Self, &str)> {
        let field = match token.as_bytes().first()? {
            b'N' => Self::Name,
            b'E' => Self::Extension,
            b'P' => Self::Parent,
            _ => return None,
        };
        let suffix = &token[1..];
        if suffix.is_empty() || matches!(suffix.as_bytes().first(), Some(b'0'..=b'9' | b'-')) {
            Some((field, suffix))
        } else {
            None
        }
    }
}

impl Slice {
    fn parse(suffix: &str) -> Option<Self> {
        fn positive(value: &str) -> Option<usize> {
            if !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            value.parse::<usize>().ok().filter(|value| *value > 0)
        }
        if suffix.is_empty() {
            return Some(Self::Whole);
        }
        if let Some(length) = suffix.strip_prefix('-') {
            return positive(length).map(Self::Last);
        }
        let (start, end) = suffix.split_once('-')?;
        let skip = positive(start)? - 1;
        let take = if end.is_empty() {
            usize::MAX
        } else {
            positive(end)?
                .checked_sub(skip)
                .filter(|count| *count > 0)?
        };
        Some(Self::Range { skip, take })
    }

    fn append(self, value: &str, out: &mut String) {
        match self {
            Self::Whole => out.push_str(value),
            Self::Range { skip, take } => out.extend(value.chars().skip(skip).take(take)),
            Self::Last(count) => {
                let skip = value.chars().count().saturating_sub(count);
                out.extend(value.chars().skip(skip));
            }
        }
    }
}

impl ImagePart {
    fn append(self, image: &ImageMetadata, out: &mut String) -> bool {
        match self {
            Self::Date | Self::Ymd => {
                let Some(date) = image.date else {
                    return false;
                };
                let (y, m, d) = (date.year(), date.month(), date.day());
                if matches!(self, Self::Date) {
                    let _ = write!(out, "{y:04}-{m:02}-{d:02}");
                } else {
                    let _ = write!(out, "{y:04}{m:02}{d:02}");
                }
            }
            Self::Width | Self::Height => {
                let pixels = if matches!(self, Self::Width) {
                    image.width
                } else {
                    image.height
                };
                let Some(pixels) = pixels else {
                    return false;
                };
                let _ = write!(out, "{pixels}");
            }
            Self::Camera => {
                let Some(camera) = &image.camera else {
                    return false;
                };
                out.push_str(camera);
            }
        }
        true
    }
}
