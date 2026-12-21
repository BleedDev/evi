//! Extra fields for `Plugin::fields`. An older host gets regular options when the stored type agrees.
use super::ui::{choices_valid, Image, Scale, Shortcut};
use crate::{ui_line, Opt, Row};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hold {
    Tweak(String),
    Hide(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    Switch {
        default: bool,
        hold: Option<Hold>,
    },
    Multiline(String),
    Number(f64),
    Slider {
        default: f64,
        scale: Scale,
    },
    Colour(String),
    MultiSelect {
        choices: Vec<(String, String)>,
        default: Vec<String>,
    },
    Button(Option<Image>),
    Notice {
        danger: bool,
    },
    Shortcut(Shortcut),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Field {
    pub key: String,
    pub title: String,
    pub description: String,
    pub control: Control,
}

impl Field {
    pub fn new(key: &str, title: &str, control: Control) -> Self {
        Self {
            key: key.into(),
            title: title.into(),
            description: String::new(),
            control,
        }
    }
    pub fn description(mut self, text: &str) -> Self {
        self.description = text.into();
        self
    }

    pub fn accepts(&self, value: &Value) -> bool {
        match &self.control {
            Control::Switch { .. } => value.is_boolean(),
            Control::Multiline(_) => value.is_string(),
            Control::Number(_) => value.as_f64().is_some_and(f64::is_finite),
            Control::Slider { scale, .. } => value.as_f64().is_some_and(|n| scale.contains(n)),
            Control::Colour(_) => value.as_str().is_some_and(colour),
            Control::MultiSelect { choices, .. } => {
                serde_json::from_value::<Vec<String>>(value.clone())
                    .is_ok_and(|v| choices_valid(choices, v.iter()))
            }
            Control::Shortcut(_) => {
                serde_json::from_value::<Shortcut>(value.clone()).is_ok_and(|s| s.valid())
            }
            Control::Notice { .. } | Control::Button(_) => false,
        }
    }
    pub fn valid(&self) -> bool {
        !self.key.is_empty()
            && !self.key.contains(crate::LABEL_SEP)
            && match &self.control {
                Control::Slider { default, scale } => scale.contains(*default),
                Control::Colour(s) => colour(s),
                Control::MultiSelect { choices, default } => choices_valid(choices, default.iter()),
                Control::Number(n) => n.is_finite(),
                Control::Shortcut(s) => s.valid(),
                Control::Button(Some(image)) => image.valid(),
                _ => true,
            }
    }
    pub(crate) fn line(&self, rich: bool, text: bool) -> Option<String> {
        if !self.valid() {
            return None;
        }
        if rich {
            return Some(ui_line(&["field_v1", &serde_json::to_string(self).ok()?]));
        }
        let row = |button, danger| {
            Row {
                id: self.key.clone(),
                title: self.title.clone(),
                text: self.description.clone(),
                button,
                danger,
                enabled: true,
            }
            .line()
        };
        let (key, title, desc) = (&self.key, &self.title, &self.description);
        Some(match &self.control {
            Control::Button(_) => row(Some(title.clone()), false),
            Control::Notice { danger } => row(None, *danger),
            Control::Switch {
                default,
                hold: None,
            } => Opt::switch(key, title, desc, *default).line(),
            Control::Multiline(s) if text && !s.contains(['\n', '\r']) => {
                Opt::text(key, title, desc, s, "").line()
            }
            Control::Colour(s) if text => Opt::text(key, title, desc, s, "#rrggbb").max(7).line(),
            Control::Slider { default, scale }
                if [*default, scale.min, scale.max, scale.step]
                    .iter()
                    .all(|n| n.fract() == 0. && n.abs() <= i32::MAX as f64) =>
            {
                Opt::number(
                    key,
                    title,
                    desc,
                    *default as i64,
                    scale.min as i64,
                    scale.max as i64,
                    scale.step as i64,
                )
                .line()
            }
            // Never replace an array with a comma-separated string in someone's settings.
            _ => return None,
        })
    }
}
fn colour(s: &str) -> bool {
    s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
}
