//! Command definitions and argument checks. Hosts can use the same validator as plugins.
use super::ui::Image;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Command {
    pub name: String,
    pub description: String,
    pub icon: Option<Image>,
    pub shape: Shape,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    Raw,
    Options(Vec<Parameter>),
    Branches(Vec<Branch>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Branch {
    pub name: String,
    pub description: String,
    pub children: Children,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Children {
    Options(Vec<Parameter>),
    Group(Vec<Subcommand>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Subcommand {
    pub name: String,
    pub description: String,
    pub options: Vec<Parameter>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Parameter {
    pub name: String,
    pub description: String,
    pub required: bool,
    pub kind: Kind,
    pub choices: Vec<(String, Argument)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text {
        min: Option<u32>,
        max: Option<u32>,
        autocomplete: bool,
    },
    Integer {
        min: Option<i64>,
        max: Option<i64>,
    },
    Number {
        min: Option<f64>,
        max: Option<f64>,
    },
    Boolean,
    User,
    Role,
    Mentionable,
    Channel(Vec<u16>),
    Attachment,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Argument {
    Text(String),
    Integer(i64),
    Number(f64),
    Boolean(bool),
    User(u64),
    Role(u64),
    Mentionable(u64),
    Channel {
        id: u64,
        kind: u16,
    },
    Attachment {
        filename: String,
        content_type: String,
        bytes: Vec<u8>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Invocation {
    pub path: Vec<String>,
    pub arguments: BTreeMap<String, Argument>,
    pub raw: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Reply(String),
    /// A draft for the user to review before sending.
    Draft(String),
}

fn bounds<T: PartialOrd>(min: Option<T>, max: Option<T>) -> bool {
    !matches!((min,max), (Some(a),Some(b)) if a>b)
}
fn within<T: PartialOrd>(value: T, min: Option<T>, max: Option<T>) -> bool {
    min.is_none_or(|v| v <= value) && max.is_none_or(|v| v >= value)
}

impl Kind {
    pub fn accepts(&self, value: &Argument) -> bool {
        match (self, value) {
            (Self::Text { min, max, .. }, Argument::Text(s)) => {
                within(s.chars().count() as u32, *min, *max)
            }
            (Self::Integer { min, max }, Argument::Integer(n)) => within(*n, *min, *max),
            (Self::Number { min, max }, Argument::Number(n)) => {
                n.is_finite() && within(*n, *min, *max)
            }
            (Self::Number { min, max }, Argument::Integer(n)) => within(*n as f64, *min, *max),
            (Self::Boolean, Argument::Boolean(_))
            | (Self::Attachment, Argument::Attachment { .. }) => true,
            (Self::Channel(types), Argument::Channel { id, kind }) => {
                *id != 0 && (types.is_empty() || types.contains(kind))
            }
            (Self::User, Argument::User(id))
            | (Self::Role, Argument::Role(id))
            | (Self::Mentionable, Argument::Mentionable(id)) => *id != 0,
            _ => false,
        }
    }
}

fn check_name(name: &str, description: &str) -> Result<(), String> {
    if !(1..=32).contains(&name.chars().count())
        || !name
            .chars()
            .all(|c| matches!(c, '-' | '_') || c.is_alphanumeric() && !c.is_uppercase())
    {
        return Err(format!("invalid command or option name: {name}"));
    }
    if !(1..=100).contains(&description.chars().count()) {
        return Err(format!("invalid description for {name}"));
    }
    Ok(())
}

fn check_group<'a>(members: impl Iterator<Item = (&'a str, &'a str)>) -> Result<(), String> {
    let mut names = HashSet::new();
    for (name, description) in members {
        check_name(name, description)?;
        if !names.insert(name) {
            return Err(format!("duplicate name: {name}"));
        }
    }
    if !(1..=25).contains(&names.len()) {
        return Err("expected 1 to 25 entries".into());
    }
    Ok(())
}

fn validate_options(options: &[Parameter]) -> Result<(), String> {
    if options.is_empty() {
        return Ok(());
    }
    check_group(
        options
            .iter()
            .map(|p| (p.name.as_str(), p.description.as_str())),
    )?;
    let mut optional = false;
    for p in options {
        if optional && p.required {
            return Err(format!("{} must precede optional parameters", p.name));
        }
        optional |= !p.required;
        let valid = match p.kind {
            Kind::Text {
                min,
                max,
                autocomplete,
            } => bounds(min, max) && (!autocomplete || p.choices.is_empty()),
            Kind::Integer { min, max } => bounds(min, max),
            Kind::Number { min, max } => {
                [min, max].into_iter().flatten().all(f64::is_finite) && bounds(min, max)
            }
            _ => p.choices.is_empty(),
        };
        let mut labels = HashSet::new();
        if !valid
            || p.choices.len() > 25
            || p.choices.iter().any(|(name, v)| {
                !(1..=100).contains(&name.chars().count())
                    || !labels.insert(name)
                    || !p.kind.accepts(v)
            })
        {
            return Err(format!("invalid choices or bounds for {}", p.name));
        }
    }
    Ok(())
}

impl Command {
    pub fn validate(&self) -> Result<(), String> {
        check_name(&self.name, &self.description)?;
        if self.icon.as_ref().is_some_and(|image| !image.valid()) {
            return Err("invalid command icon".into());
        }
        match &self.shape {
            Shape::Raw => Ok(()),
            Shape::Options(params) => validate_options(params),
            Shape::Branches(branches) => {
                check_group(
                    branches
                        .iter()
                        .map(|b| (b.name.as_str(), b.description.as_str())),
                )?;
                for branch in branches {
                    match &branch.children {
                        Children::Options(params) => validate_options(params)?,
                        Children::Group(group) => {
                            check_group(
                                group
                                    .iter()
                                    .map(|s| (s.name.as_str(), s.description.as_str())),
                            )?;
                            for sub in group {
                                validate_options(&sub.options)?;
                            }
                        }
                    }
                }
                Ok(())
            }
        }
    }
    pub fn parameters(&self, path: &[String]) -> Option<&[Parameter]> {
        match (&self.shape, path) {
            (Shape::Options(params), []) => Some(params),
            (Shape::Branches(branches), [name, tail @ ..]) => {
                let branch = branches.iter().find(|b| b.name == *name)?;
                match (&branch.children, tail) {
                    (Children::Options(params), []) => Some(params),
                    (Children::Group(group), [sub]) => {
                        Some(&group.iter().find(|s| s.name == *sub)?.options)
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }
    /// Validate a completed call. Autocomplete requests can still be missing required arguments.
    pub fn accepts(&self, call: &Invocation) -> bool {
        if self.shape == Shape::Raw {
            return call.path.is_empty() && call.arguments.is_empty() && call.raw.is_some();
        }
        let Some(params) = self.parameters(&call.path) else {
            return false;
        };
        call.raw.is_none()
            && params
                .iter()
                .all(|p| !p.required || call.arguments.contains_key(&p.name))
            && call.arguments.iter().all(|(name, v)| {
                params.iter().any(|p| {
                    p.name == *name
                        && p.kind.accepts(v)
                        && (p.choices.is_empty()
                            || p.choices.iter().any(|(_, allowed)| allowed == v))
                })
            })
    }
}
