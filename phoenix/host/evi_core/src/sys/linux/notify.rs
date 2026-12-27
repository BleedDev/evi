//! The desktop's own notifications, for what Evi has to say while its window is closed.

use std::time::Duration;

use super::dbus::{Bus, Failed, Value};

const SERVICE: &str = "org.freedesktop.Notifications";
const WAIT: Duration = Duration::from_secs(5);

/// Shows one. Waits for the desktop: not for Phoenix's threads
pub(crate) fn notify(title: &str, body: &str) -> bool {
    match Bus::session(WAIT).and_then(|mut bus| send(&mut bus, title, body)) {
        Ok(()) => true,
        Err(Failed::Said(e) | Failed::Lost(e)) => {
            crate::log(&format!("notices: the desktop shows none ({e})"));
            false
        }
    }
}

fn send(bus: &mut Bus, title: &str, body: &str) -> Result<(), Failed> {
    // Desktops read the body as markup, not the title
    let body = body.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let args = vec![
        Value::str("Evi"),
        Value::U32(0),
        Value::str(""),
        Value::str(title),
        Value::str(&body),
        Value::Array("s".into(), vec![]),
        Value::options(vec![]),
        // How long is up to the desktop
        Value::I32(-1),
    ];
    bus.call(SERVICE, "/org/freedesktop/Notifications", SERVICE, "Notify", args, WAIT).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::super::dbus::service::Private;
    use super::*;

    #[test]
    fn asks_the_desktop() {
        let Some(private) = Private::new() else { return eprintln!("no dbus-daemon here") };
        assert!(send(&mut private.join(), "a", "b").is_err(), "nobody shows them");
        let (said, heard) = std::sync::mpsc::channel();
        private.serve(SERVICE, move |m| {
            let _ = said.send((m.member.clone(), m.body.iter().map(|v| v.text().unwrap_or("").to_string()).collect::<Vec<_>>()));
            (Ok(vec![Value::U32(1)]), vec![])
        });
        assert_eq!(send(&mut private.join(), "Ana & co", "<b>hi</b>"), Ok(()));
        let (member, body) = heard.recv_timeout(WAIT).unwrap();
        assert_eq!((&*member, body.len()), ("Notify", 8));
        assert_eq!((&*body[0], &*body[3], &*body[4]), ("Evi", "Ana & co", "&lt;b&gt;hi&lt;/b&gt;"));
    }
}
