//! Talking to the user: in the terminal, or in a window of the desktop's own (KDE's kdialog, everyone
//! else's zenity) when there's none, as when the program is double-clicked.

use std::io::{BufRead, IsTerminal, Write};
use std::process::{Command, Stdio};

use crate::place::Folders;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ask {
    Terminal,
    Kdialog,
    Zenity,
    /// Nothing is asked: every question has its safe answer
    Quiet,
}

impl Ask {
    pub fn here(f: &Folders) -> Ask {
        if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
            return Ask::Terminal;
        }
        let screen = ["WAYLAND_DISPLAY", "DISPLAY"].iter().any(|v| std::env::var_os(v).is_some_and(|v| !v.is_empty()));
        let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.to_ascii_uppercase().contains("KDE"));
        let mut windows = [(Ask::Zenity, "zenity"), (Ask::Kdialog, "kdialog")];
        if kde {
            windows.reverse();
        }
        windows.into_iter().find(|w| screen && f.program(w.1).is_some()).map_or(Ask::Quiet, |w| w.0)
    }

    /// A question with yes and no. `safe`: the answer when it can't be asked, or none is given
    pub fn yes(self, question: &str, safe: bool) -> bool {
        match self {
            Ask::Terminal => {
                print!("{question} [{}] ", if safe { "Y/n" } else { "y/N" });
                let _ = std::io::stdout().flush();
                let mut line = String::new();
                if std::io::stdin().lock().read_line(&mut line).is_err() {
                    return safe;
                }
                match line.trim().to_ascii_lowercase().as_str() {
                    "y" | "yes" => true,
                    "n" | "no" => false,
                    _ => safe,
                }
            }
            Ask::Kdialog => run("kdialog", &["--title", "Evi", "--yesno", question]).unwrap_or(safe),
            Ask::Zenity => run("zenity", &["--question", "--title=Evi", "--width=420", &format!("--text={}", escaped(question))]).unwrap_or(safe),
            Ask::Quiet => safe,
        }
    }

    pub fn say(self, text: &str) {
        match self {
            Ask::Kdialog => drop(run("kdialog", &["--title", "Evi", "--msgbox", text])),
            Ask::Zenity => drop(run("zenity", &["--info", "--title=Evi", "--width=420", &format!("--text={}", escaped(text))])),
            _ => println!("{text}"),
        }
    }

    pub fn fail(self, text: &str) {
        match self {
            Ask::Kdialog => drop(run("kdialog", &["--title", "Evi", "--error", text])),
            Ask::Zenity => drop(run("zenity", &["--error", "--title=Evi", "--width=420", &format!("--text={}", escaped(text))])),
            _ => eprintln!("{text}"),
        }
    }
}

/// Whether it ended with yes (0). None when it can't be started
fn run(program: &str, args: &[&str]) -> Option<bool> {
    Some(Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().ok()?.success())
}

/// zenity reads its text as markup
fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
