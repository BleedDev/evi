//! Written by scripts/phoenix-strings.ts from the desktop plugin's strings.ts: change that one.
#![allow(dead_code)]

use evi_plugin::extensions::stores::{StoreKind, UserSettings};
use std::sync::atomic::{AtomicUsize, Ordering};

enum Message {
    Text(&'static str),
    /// The forms for a count by CLDR's names, and the one for every other
    Count(&'static [(&'static str, &'static str)], &'static str),
}
use Message::{Count, Text};

/// Which of `LANGUAGES` is Discord's; 0 is English
static LANGUAGE: AtomicUsize = AtomicUsize::new(0);

/// Takes on Discord's language, on this PC as Evi knows it. Whether it's another one than before
pub fn follow(evi: evi_plugin::Evi) -> bool {
    let settings = evi.store_snapshot::<UserSettings>(StoreKind::UserSettings);
    let Some(tag) = settings.ok().and_then(|s| s.locale) else { return false };
    set(&tag)
}

/// The same tag, else the same language in any region, else English
pub fn set(tag: &str) -> bool {
    let want = tag.trim().replace('_', "-").to_lowercase();
    let base = want.split('-').next().unwrap_or_default();
    let place = |f: &dyn Fn(String) -> bool| LANGUAGES.iter().position(|(l, _)| f(l.to_lowercase()));
    let now = place(&|l| l == want).or_else(|| place(&|l| l == base)).or_else(|| place(&|l| l.split('-').next() == Some(base))).unwrap_or(0);
    LANGUAGE.swap(now, Ordering::Relaxed) != now
}

/// Such as "de" or "pt-BR"
pub fn language() -> &'static str {
    LANGUAGES[LANGUAGE.load(Ordering::Relaxed)].0
}

fn message(key: &str) -> Option<(&'static str, &'static Message)> {
    let of = |n: usize| LANGUAGES[n].1.iter().find(|(k, _)| *k == key).map(|(_, m)| (LANGUAGES[n].0, m));
    of(LANGUAGE.load(Ordering::Relaxed)).or_else(|| of(0))
}

/// CLDR's plural form of a whole number, for the languages Evi speaks
fn form(language: &str, n: u64) -> &'static str {
    let (tens, hundreds) = (n % 10, n % 100);
    let few = (2..=4).contains(&tens) && !(12..=14).contains(&hundreds);
    match language.split('-').next().unwrap_or_default() {
        "ja" => "other",
        "fr" | "pt" if n < 2 => "one",
        "ru" if tens == 1 && hundreds != 11 => "one",
        "ru" if few => "few",
        "ru" => "many",
        "pl" if n == 1 => "one",
        "pl" if few => "few",
        "pl" => "many",
        "fr" | "pt" => "other",
        _ if n == 1 => "one",
        _ => "other",
    }
}

/// The text of `key`; one nobody has is the key itself, so it's noticed
pub fn t(key: &'static str) -> &'static str {
    match message(key) {
        Some((_, Text(text) | Count(_, text))) => *text,
        None => key,
    }
}

/// `t` with its `{name}`s filled in; unknown ones stay as written. A `count` picks the plural form
pub fn tv(key: &'static str, vars: &[(&str, &str)]) -> String {
    let count = || vars.iter().find(|(name, _)| *name == "count").and_then(|(_, n)| n.parse().ok()).unwrap_or(0);
    let mut rest = match message(key) {
        Some((_, Text(text))) => *text,
        Some((language, Count(forms, other))) => {
            let form = form(language, count());
            forms.iter().find(|(name, _)| *name == form).map_or(*other, |(_, text)| *text)
        }
        None => key,
    };
    let mut out = String::with_capacity(rest.len() + 16);
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        let filled = rest.find('}').and_then(|end| vars.iter().find(|(name, _)| *name == &rest[1..end]).map(|(_, value)| (end, value)));
        match filled {
            Some((end, value)) => {
                out.push_str(value);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// `tv` for a count
pub fn tc(key: &'static str, count: u64) -> String {
    tv(key, &[("count", &count.to_string())])
}

static LANGUAGES: &[(&str, &[(&str, Message)])] = &[
    ("en", &[
        ("settings.showOnProfiles", Text("On profiles")),
        ("settings.showOnProfiles.description", Text("Next to the badges on someone's profile.")),
        ("settings.showInChat", Text("In chat")),
        ("settings.showInChat.description", Text("After the name on each message.")),
        ("settings.showInMemberList", Text("In the member list")),
        ("settings.showInMemberList.description", Text("After each name in a server's member list.")),
        ("settings.showOwn", Text("Your own devices")),
        ("settings.showOwn.description", Text("Show which of your own clients are online too.")),
        ("status.online", Text("Online")),
        ("status.idle", Text("Idle")),
        ("status.dnd", Text("Do Not Disturb")),
        ("device.desktop", Text("desktop")),
        ("device.mobile", Text("mobile")),
        ("device.web", Text("the web")),
        ("device.embedded", Text("a console")),
        ("tooltip", Text("{status} on {device}")),
    ]),
    ("de", &[
        ("settings.showOnProfiles", Text("In Profilen")),
        ("settings.showOnProfiles.description", Text("Neben den Abzeichen im Profil einer Person.")),
        ("settings.showInChat", Text("Im Chat")),
        ("settings.showInChat.description", Text("Hinter dem Namen bei jeder Nachricht.")),
        ("settings.showInMemberList", Text("In der Mitgliederliste")),
        ("settings.showInMemberList.description", Text("Hinter jedem Namen in der Mitgliederliste eines Servers.")),
        ("settings.showOwn", Text("Deine eigenen Geräte")),
        ("settings.showOwn.description", Text("Zeigt auch, welche deiner eigenen Clients online sind.")),
        ("status.online", Text("Online")),
        ("status.idle", Text("Abwesend")),
        ("status.dnd", Text("Bitte nicht stören")),
        ("device.desktop", Text("auf dem Desktop")),
        ("device.mobile", Text("auf dem Handy")),
        ("device.web", Text("im Web")),
        ("device.embedded", Text("auf einer Konsole")),
        ("tooltip", Text("{status} {device}")),
    ]),
    ("es", &[
        ("settings.showOnProfiles", Text("En los perfiles")),
        ("settings.showOnProfiles.description", Text("Junto a las insignias del perfil de alguien.")),
        ("settings.showInChat", Text("En el chat")),
        ("settings.showInChat.description", Text("Después del nombre en cada mensaje.")),
        ("settings.showInMemberList", Text("En la lista de miembros")),
        ("settings.showInMemberList.description", Text("Después de cada nombre en la lista de miembros de un servidor.")),
        ("settings.showOwn", Text("Tus propios dispositivos")),
        ("settings.showOwn.description", Text("Muestra también cuáles de tus propios clientes están conectados.")),
        ("status.online", Text("En línea")),
        ("status.idle", Text("Ausente")),
        ("status.dnd", Text("No molestar")),
        ("device.desktop", Text("el escritorio")),
        ("device.mobile", Text("el móvil")),
        ("device.web", Text("la web")),
        ("device.embedded", Text("una consola")),
        ("tooltip", Text("{status} en {device}")),
    ]),
    ("fr", &[
        ("settings.showOnProfiles", Text("Sur les profils")),
        ("settings.showOnProfiles.description", Text("À côté des badges sur le profil de quelqu'un.")),
        ("settings.showInChat", Text("Dans le chat")),
        ("settings.showInChat.description", Text("Après le nom sur chaque message.")),
        ("settings.showInMemberList", Text("Dans la liste des membres")),
        ("settings.showInMemberList.description", Text("Après chaque nom dans la liste des membres d'un serveur.")),
        ("settings.showOwn", Text("Tes propres appareils")),
        ("settings.showOwn.description", Text("Affiche aussi lesquels de tes propres clients sont en ligne.")),
        ("status.online", Text("En ligne")),
        ("status.idle", Text("Inactif")),
        ("status.dnd", Text("Ne pas déranger")),
        ("device.desktop", Text("sur ordinateur")),
        ("device.mobile", Text("sur mobile")),
        ("device.web", Text("sur le web")),
        ("device.embedded", Text("sur console")),
        ("tooltip", Text("{status} {device}")),
    ]),
    ("ja", &[
        ("settings.showOnProfiles", Text("プロフィール")),
        ("settings.showOnProfiles.description", Text("ユーザープロフィールのバッジの横に表示します。")),
        ("settings.showInChat", Text("チャット")),
        ("settings.showInChat.description", Text("各メッセージの名前の後ろに表示します。")),
        ("settings.showInMemberList", Text("メンバーリスト")),
        ("settings.showInMemberList.description", Text("サーバーのメンバーリストの各名前の後ろに表示します。")),
        ("settings.showOwn", Text("自分のデバイス")),
        ("settings.showOwn.description", Text("自分のクライアントのうちオンラインのものも表示します。")),
        ("status.online", Text("オンライン")),
        ("status.idle", Text("退席中")),
        ("status.dnd", Text("取り込み中")),
        ("device.desktop", Text("デスクトップ")),
        ("device.mobile", Text("モバイル")),
        ("device.web", Text("ウェブ")),
        ("device.embedded", Text("ゲーム機")),
        ("tooltip", Text("{device}で{status}")),
    ]),
    ("pl", &[
        ("settings.showOnProfiles", Text("Na profilach")),
        ("settings.showOnProfiles.description", Text("Obok odznak na profilu użytkownika.")),
        ("settings.showInChat", Text("Na czacie")),
        ("settings.showInChat.description", Text("Po nazwie przy każdej wiadomości.")),
        ("settings.showInMemberList", Text("Na liście członków")),
        ("settings.showInMemberList.description", Text("Po każdej nazwie na liście członków serwera.")),
        ("settings.showOwn", Text("Twoje urządzenia")),
        ("settings.showOwn.description", Text("Pokazuje też, które z twoich klientów są online.")),
        ("status.online", Text("Online")),
        ("status.idle", Text("Zaraz wracam")),
        ("status.dnd", Text("Nie przeszkadzać")),
        ("device.desktop", Text("na komputerze")),
        ("device.mobile", Text("na telefonie")),
        ("device.web", Text("w przeglądarce")),
        ("device.embedded", Text("na konsoli")),
        ("tooltip", Text("{status} {device}")),
    ]),
    ("pt-BR", &[
        ("settings.showOnProfiles", Text("Nos perfis")),
        ("settings.showOnProfiles.description", Text("Ao lado das insígnias no perfil de alguém.")),
        ("settings.showInChat", Text("No chat")),
        ("settings.showInChat.description", Text("Depois do nome em cada mensagem.")),
        ("settings.showInMemberList", Text("Na lista de membros")),
        ("settings.showInMemberList.description", Text("Depois de cada nome na lista de membros de um servidor.")),
        ("settings.showOwn", Text("Seus próprios dispositivos")),
        ("settings.showOwn.description", Text("Mostra também quais dos seus próprios clientes estão online.")),
        ("status.online", Text("Online")),
        ("status.idle", Text("Ausente")),
        ("status.dnd", Text("Não perturbe")),
        ("device.desktop", Text("no computador")),
        ("device.mobile", Text("no celular")),
        ("device.web", Text("na web")),
        ("device.embedded", Text("em um console")),
        ("tooltip", Text("{status} {device}")),
    ]),
    ("ru", &[
        ("settings.showOnProfiles", Text("В профилях")),
        ("settings.showOnProfiles.description", Text("Рядом со значками в профиле пользователя.")),
        ("settings.showInChat", Text("В чате")),
        ("settings.showInChat.description", Text("После имени в каждом сообщении.")),
        ("settings.showInMemberList", Text("В списке участников")),
        ("settings.showInMemberList.description", Text("После каждого имени в списке участников сервера.")),
        ("settings.showOwn", Text("Ваши устройства")),
        ("settings.showOwn.description", Text("Показывать также, какие из ваших клиентов сейчас в сети.")),
        ("status.online", Text("В сети")),
        ("status.idle", Text("Не активен")),
        ("status.dnd", Text("Не беспокоить")),
        ("device.desktop", Text("на компьютере")),
        ("device.mobile", Text("на телефоне")),
        ("device.web", Text("в браузере")),
        ("device.embedded", Text("на консоли")),
        ("tooltip", Text("{status} {device}")),
    ]),
    ("tr", &[
        ("settings.showOnProfiles", Text("Profillerde")),
        ("settings.showOnProfiles.description", Text("Birinin profilinde rozetlerin yanında.")),
        ("settings.showInChat", Text("Sohbette")),
        ("settings.showInChat.description", Text("Her mesajda adın yanında.")),
        ("settings.showInMemberList", Text("Üye listesinde")),
        ("settings.showInMemberList.description", Text("Bir sunucunun üye listesinde her adın yanında.")),
        ("settings.showOwn", Text("Kendi cihazların")),
        ("settings.showOwn.description", Text("Kendi istemcilerinden hangilerinin çevrimiçi olduğunu da gösterir.")),
        ("status.online", Text("Çevrimiçi")),
        ("status.idle", Text("Boşta")),
        ("status.dnd", Text("Rahatsız Etmeyin")),
        ("device.desktop", Text("Masaüstünde")),
        ("device.mobile", Text("Mobilde")),
        ("device.web", Text("Web'de")),
        ("device.embedded", Text("Konsolda")),
        ("tooltip", Text("{device} {status}")),
    ]),
];
