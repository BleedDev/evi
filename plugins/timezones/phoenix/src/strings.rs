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
        ("diff.same", Text("same time as you")),
        ("diff.ahead", Text("{amount} ahead of you")),
        ("diff.behind", Text("{amount} behind you")),
        ("amount.h", Text("{h}h")),
        ("amount.m", Text("{m}m")),
        ("amount.hm", Text("{h}h {m}m")),
        ("settings.timeFormat", Text("Time format")),
        ("settings.timeFormat.description", Text("Auto follows Discord's language.")),
        ("settings.timeFormat.auto", Text("Auto")),
        ("settings.timeFormat.12h", Text("12-hour (3:42 PM)")),
        ("settings.timeFormat.24h", Text("24-hour (15:42)")),
        ("settings.chatTime", Text("Time in chat")),
        ("settings.chatTime.description", Text("Their time right now, or what their clock said when they sent the message.")),
        ("settings.chatTime.current", Text("Current time")),
        ("settings.chatTime.sent", Text("When the message was sent")),
        ("settings.inChat", Text("In chat")),
        ("settings.inChat.description", Text("After the name on each message.")),
        ("settings.onProfiles", Text("On profiles")),
        ("settings.onProfiles.description", Text("A clock next to the badges; hover it for their time.")),
        ("settings.inMemberList", Text("In the member list")),
        ("settings.inMemberList.description", Text("After each name in the member list.")),
        ("user.them", Text("them")),
        ("tooltip.theirs", Text("Their time")),
        ("tooltip.sent", Text("Their time when sent")),
        ("picker.title", Text("Set timezone for {name}")),
        ("picker.now", Text("Now {city}, {time} there.")),
        ("picker.hint", Text("Search a city, a region, an abbreviation like EST, or an offset like UTC+3.")),
        ("picker.close", Text("Close")),
        ("picker.search", Text("Search timezones")),
        ("picker.placeholder", Text("Istanbul, PST, UTC+3…")),
        ("picker.list", Text("Timezones")),
        ("picker.empty", Text("No timezone matches “{query}”.")),
        ("picker.you", Text("You")),
        ("toast.set", Text("Timezone set for {name}: {city}")),
        ("saved.people", Text("People")),
        ("saved.nobody", Text("Nobody yet. Right-click someone and choose Set Timezone.")),
        ("saved.change", Text("Change")),
        ("saved.remove", Text("Remove")),
        ("menu.set", Text("Set Timezone")),
        ("menu.remove", Text("Remove Timezone")),
    ]),
    ("de", &[
        ("diff.same", Text("gleiche Zeit wie du")),
        ("diff.ahead", Text("{amount} vor dir")),
        ("diff.behind", Text("{amount} hinter dir")),
        ("amount.h", Text("{h} Std.")),
        ("amount.m", Text("{m} Min.")),
        ("amount.hm", Text("{h} Std. {m} Min.")),
        ("settings.timeFormat", Text("Zeitformat")),
        ("settings.timeFormat.description", Text("Automatisch richtet sich nach der Sprache von Discord.")),
        ("settings.timeFormat.auto", Text("Automatisch")),
        ("settings.timeFormat.12h", Text("12-Stunden (3:42 PM)")),
        ("settings.timeFormat.24h", Text("24-Stunden (15:42)")),
        ("settings.chatTime", Text("Zeit im Chat")),
        ("settings.chatTime.description", Text("Die aktuelle Uhrzeit der Person oder die, die bei ihr galt, als sie die Nachricht gesendet hat.")),
        ("settings.chatTime.current", Text("Aktuelle Uhrzeit")),
        ("settings.chatTime.sent", Text("Beim Senden der Nachricht")),
        ("settings.inChat", Text("Im Chat")),
        ("settings.inChat.description", Text("Hinter dem Namen bei jeder Nachricht.")),
        ("settings.onProfiles", Text("In Profilen")),
        ("settings.onProfiles.description", Text("Eine Uhr neben den Abzeichen. Fahre darüber, um die Uhrzeit zu sehen.")),
        ("settings.inMemberList", Text("In der Mitgliederliste")),
        ("settings.inMemberList.description", Text("Hinter jedem Namen in der Mitgliederliste.")),
        ("user.them", Text("die Person")),
        ("tooltip.theirs", Text("Ortszeit")),
        ("tooltip.sent", Text("Ortszeit beim Senden")),
        ("picker.title", Text("Zeitzone für {name} festlegen")),
        ("picker.now", Text("Dort ist es jetzt {time} ({city}).")),
        ("picker.hint", Text("Suche nach einer Stadt, einer Region, einer Abkürzung wie EST oder einem Offset wie UTC+3.")),
        ("picker.close", Text("Schließen")),
        ("picker.search", Text("Zeitzonen durchsuchen")),
        ("picker.placeholder", Text("Istanbul, PST, UTC+3…")),
        ("picker.list", Text("Zeitzonen")),
        ("picker.empty", Text("Keine Zeitzone passt zu „{query}“.")),
        ("picker.you", Text("Du")),
        ("toast.set", Text("Zeitzone für {name} festgelegt: {city}")),
        ("saved.people", Text("Personen")),
        ("saved.nobody", Text("Noch niemand. Klicke jemanden mit der rechten Maustaste an und wähle „Zeitzone festlegen“.")),
        ("saved.change", Text("Ändern")),
        ("saved.remove", Text("Entfernen")),
        ("menu.set", Text("Zeitzone festlegen")),
        ("menu.remove", Text("Zeitzone entfernen")),
    ]),
    ("es", &[
        ("diff.same", Text("la misma hora que tú")),
        ("diff.ahead", Text("{amount} por delante de ti")),
        ("diff.behind", Text("{amount} por detrás de ti")),
        ("amount.h", Text("{h} h")),
        ("amount.m", Text("{m} min")),
        ("amount.hm", Text("{h} h {m} min")),
        ("settings.timeFormat", Text("Formato de hora")),
        ("settings.timeFormat.description", Text("Automático sigue el idioma de Discord.")),
        ("settings.timeFormat.auto", Text("Automático")),
        ("settings.timeFormat.12h", Text("12 horas (3:42 PM)")),
        ("settings.timeFormat.24h", Text("24 horas (15:42)")),
        ("settings.chatTime", Text("Hora en el chat")),
        ("settings.chatTime.description", Text("Su hora actual, o la que marcaba su reloj cuando envió el mensaje.")),
        ("settings.chatTime.current", Text("Hora actual")),
        ("settings.chatTime.sent", Text("Cuando se envió el mensaje")),
        ("settings.inChat", Text("En el chat")),
        ("settings.inChat.description", Text("Después del nombre en cada mensaje.")),
        ("settings.onProfiles", Text("En los perfiles")),
        ("settings.onProfiles.description", Text("Un reloj junto a las insignias; pasa el cursor por encima para ver su hora.")),
        ("settings.inMemberList", Text("En la lista de miembros")),
        ("settings.inMemberList.description", Text("Después de cada nombre en la lista de miembros.")),
        ("user.them", Text("esta persona")),
        ("tooltip.theirs", Text("Su hora")),
        ("tooltip.sent", Text("Su hora al enviarlo")),
        ("picker.title", Text("Establecer la zona horaria de {name}")),
        ("picker.now", Text("Ahora en {city} son las {time}.")),
        ("picker.hint", Text("Busca una ciudad, una región, una abreviatura como EST o un desfase como UTC+3.")),
        ("picker.close", Text("Cerrar")),
        ("picker.search", Text("Buscar zonas horarias")),
        ("picker.placeholder", Text("Estambul, PST, UTC+3…")),
        ("picker.list", Text("Zonas horarias")),
        ("picker.empty", Text("Ninguna zona horaria coincide con «{query}».")),
        ("picker.you", Text("Tú")),
        ("toast.set", Text("Zona horaria de {name} establecida: {city}")),
        ("saved.people", Text("Personas")),
        ("saved.nobody", Text("Todavía nadie. Haz clic derecho en alguien y elige Establecer zona horaria.")),
        ("saved.change", Text("Cambiar")),
        ("saved.remove", Text("Quitar")),
        ("menu.set", Text("Establecer zona horaria")),
        ("menu.remove", Text("Quitar zona horaria")),
    ]),
    ("fr", &[
        ("diff.same", Text("même heure que toi")),
        ("diff.ahead", Text("{amount} d'avance sur toi")),
        ("diff.behind", Text("{amount} de retard sur toi")),
        ("amount.h", Text("{h} h")),
        ("amount.m", Text("{m} min")),
        ("amount.hm", Text("{h} h {m} min")),
        ("settings.timeFormat", Text("Format de l'heure")),
        ("settings.timeFormat.description", Text("Auto suit la langue de Discord.")),
        ("settings.timeFormat.auto", Text("Auto")),
        ("settings.timeFormat.12h", Text("12 heures (3:42 PM)")),
        ("settings.timeFormat.24h", Text("24 heures (15:42)")),
        ("settings.chatTime", Text("Heure dans le chat")),
        ("settings.chatTime.description", Text("Son heure actuelle, ou l'heure qu'il était chez cette personne quand elle a envoyé le message.")),
        ("settings.chatTime.current", Text("Heure actuelle")),
        ("settings.chatTime.sent", Text("À l'envoi du message")),
        ("settings.inChat", Text("Dans le chat")),
        ("settings.inChat.description", Text("Après le nom sur chaque message.")),
        ("settings.onProfiles", Text("Sur les profils")),
        ("settings.onProfiles.description", Text("Une horloge à côté des badges ; survole-la pour voir son heure.")),
        ("settings.inMemberList", Text("Dans la liste des membres")),
        ("settings.inMemberList.description", Text("Après chaque nom dans la liste des membres.")),
        ("user.them", Text("cette personne")),
        ("tooltip.theirs", Text("Son heure")),
        ("tooltip.sent", Text("Son heure à l'envoi")),
        ("picker.title", Text("Définir le fuseau horaire de {name}")),
        ("picker.now", Text("Là-bas ({city}), il est {time}.")),
        ("picker.hint", Text("Cherche une ville, une région, une abréviation comme EST ou un décalage comme UTC+3.")),
        ("picker.close", Text("Fermer")),
        ("picker.search", Text("Rechercher un fuseau horaire")),
        ("picker.placeholder", Text("Istanbul, PST, UTC+3…")),
        ("picker.list", Text("Fuseaux horaires")),
        ("picker.empty", Text("Aucun fuseau horaire ne correspond à « {query} ».")),
        ("picker.you", Text("Toi")),
        ("toast.set", Text("Fuseau horaire de {name} défini : {city}")),
        ("saved.people", Text("Personnes")),
        ("saved.nobody", Text("Personne pour l'instant. Fais un clic droit sur quelqu'un et choisis Définir le fuseau horaire.")),
        ("saved.change", Text("Modifier")),
        ("saved.remove", Text("Retirer")),
        ("menu.set", Text("Définir le fuseau horaire")),
        ("menu.remove", Text("Retirer le fuseau horaire")),
    ]),
    ("ja", &[
        ("diff.same", Text("あなたと同じ時刻")),
        ("diff.ahead", Text("あなたより{amount}進んでいます")),
        ("diff.behind", Text("あなたより{amount}遅れています")),
        ("amount.h", Text("{h}時間")),
        ("amount.m", Text("{m}分")),
        ("amount.hm", Text("{h}時間{m}分")),
        ("settings.timeFormat", Text("時刻の形式")),
        ("settings.timeFormat.description", Text("「自動」は Discord の言語に合わせます。")),
        ("settings.timeFormat.auto", Text("自動")),
        ("settings.timeFormat.12h", Text("12時間制（3:42 PM）")),
        ("settings.timeFormat.24h", Text("24時間制（15:42）")),
        ("settings.chatTime", Text("チャットの時刻")),
        ("settings.chatTime.description", Text("相手の現在の時刻、またはメッセージを送信したときの相手の時計の時刻。")),
        ("settings.chatTime.current", Text("現在の時刻")),
        ("settings.chatTime.sent", Text("メッセージ送信時")),
        ("settings.inChat", Text("チャット")),
        ("settings.inChat.description", Text("各メッセージの名前の後ろに表示します。")),
        ("settings.onProfiles", Text("プロフィール")),
        ("settings.onProfiles.description", Text("バッジの横に時計を表示します。マウスを重ねると相手の時刻が表示されます。")),
        ("settings.inMemberList", Text("メンバーリスト")),
        ("settings.inMemberList.description", Text("メンバーリストの各名前の後ろに表示します。")),
        ("user.them", Text("この人")),
        ("tooltip.theirs", Text("相手の時刻")),
        ("tooltip.sent", Text("送信時の相手の時刻")),
        ("picker.title", Text("{name}のタイムゾーンを設定")),
        ("picker.now", Text("現在、{city}は{time}です。")),
        ("picker.hint", Text("都市名、地域名、EST などの略称、UTC+3 などのオフセットで検索できます。")),
        ("picker.close", Text("閉じる")),
        ("picker.search", Text("タイムゾーンを検索")),
        ("picker.placeholder", Text("Istanbul、PST、UTC+3…")),
        ("picker.list", Text("タイムゾーン")),
        ("picker.empty", Text("「{query}」に一致するタイムゾーンはありません。")),
        ("picker.you", Text("あなた")),
        ("toast.set", Text("{name}のタイムゾーンを設定しました：{city}")),
        ("saved.people", Text("ユーザー")),
        ("saved.nobody", Text("まだ誰も設定されていません。ユーザーを右クリックして「タイムゾーンを設定」を選んでください。")),
        ("saved.change", Text("変更")),
        ("saved.remove", Text("削除")),
        ("menu.set", Text("タイムゾーンを設定")),
        ("menu.remove", Text("タイムゾーンを削除")),
    ]),
    ("pl", &[
        ("diff.same", Text("ta sama godzina co u Ciebie")),
        ("diff.ahead", Text("{amount} do przodu względem Ciebie")),
        ("diff.behind", Text("{amount} do tyłu względem Ciebie")),
        ("amount.h", Text("{h} godz.")),
        ("amount.m", Text("{m} min")),
        ("amount.hm", Text("{h} godz. {m} min")),
        ("settings.timeFormat", Text("Format czasu")),
        ("settings.timeFormat.description", Text("Automatyczny dopasowuje się do języka Discorda.")),
        ("settings.timeFormat.auto", Text("Automatyczny")),
        ("settings.timeFormat.12h", Text("12-godzinny (3:42 PM)")),
        ("settings.timeFormat.24h", Text("24-godzinny (15:42)")),
        ("settings.chatTime", Text("Czas na czacie")),
        ("settings.chatTime.description", Text("Aktualna godzina u tej osoby albo ta, którą miała na zegarze, gdy wysłała wiadomość.")),
        ("settings.chatTime.current", Text("Aktualny czas")),
        ("settings.chatTime.sent", Text("W chwili wysłania wiadomości")),
        ("settings.inChat", Text("Na czacie")),
        ("settings.inChat.description", Text("Po nazwie przy każdej wiadomości.")),
        ("settings.onProfiles", Text("W profilach")),
        ("settings.onProfiles.description", Text("Zegar obok odznak. Najedź na niego, aby zobaczyć godzinę tej osoby.")),
        ("settings.inMemberList", Text("Na liście członków")),
        ("settings.inMemberList.description", Text("Po każdej nazwie na liście członków.")),
        ("user.them", Text("ta osoba")),
        ("tooltip.theirs", Text("Czas tej osoby")),
        ("tooltip.sent", Text("Czas tej osoby w chwili wysłania")),
        ("picker.title", Text("Ustaw strefę czasową dla: {name}")),
        ("picker.now", Text("Teraz w miejscowości {city} jest {time}.")),
        ("picker.hint", Text("Wyszukaj miasto, region, skrót taki jak EST albo przesunięcie takie jak UTC+3.")),
        ("picker.close", Text("Zamknij")),
        ("picker.search", Text("Szukaj stref czasowych")),
        ("picker.placeholder", Text("Stambuł, PST, UTC+3…")),
        ("picker.list", Text("Strefy czasowe")),
        ("picker.empty", Text("Żadna strefa czasowa nie pasuje do „{query}”.")),
        ("picker.you", Text("Ty")),
        ("toast.set", Text("Ustawiono strefę czasową dla {name}: {city}")),
        ("saved.people", Text("Osoby")),
        ("saved.nobody", Text("Jeszcze nikogo. Kliknij kogoś prawym przyciskiem myszy i wybierz Ustaw strefę czasową.")),
        ("saved.change", Text("Zmień")),
        ("saved.remove", Text("Usuń")),
        ("menu.set", Text("Ustaw strefę czasową")),
        ("menu.remove", Text("Usuń strefę czasową")),
    ]),
    ("pt-BR", &[
        ("diff.same", Text("mesmo horário que o seu")),
        ("diff.ahead", Text("{amount} à frente de você")),
        ("diff.behind", Text("{amount} atrás de você")),
        ("amount.h", Text("{h}h")),
        ("amount.m", Text("{m}min")),
        ("amount.hm", Text("{h}h {m}min")),
        ("settings.timeFormat", Text("Formato de hora")),
        ("settings.timeFormat.description", Text("Automático segue o idioma do Discord.")),
        ("settings.timeFormat.auto", Text("Automático")),
        ("settings.timeFormat.12h", Text("12 horas (3:42 PM)")),
        ("settings.timeFormat.24h", Text("24 horas (15:42)")),
        ("settings.chatTime", Text("Hora no chat")),
        ("settings.chatTime.description", Text("A hora atual da pessoa, ou a que o relógio dela marcava quando ela enviou a mensagem.")),
        ("settings.chatTime.current", Text("Hora atual")),
        ("settings.chatTime.sent", Text("Quando a mensagem foi enviada")),
        ("settings.inChat", Text("No chat")),
        ("settings.inChat.description", Text("Depois do nome em cada mensagem.")),
        ("settings.onProfiles", Text("Nos perfis")),
        ("settings.onProfiles.description", Text("Um relógio ao lado das insígnias; passe o mouse por cima para ver a hora da pessoa.")),
        ("settings.inMemberList", Text("Na lista de membros")),
        ("settings.inMemberList.description", Text("Depois de cada nome na lista de membros.")),
        ("user.them", Text("essa pessoa")),
        ("tooltip.theirs", Text("Hora dela")),
        ("tooltip.sent", Text("Hora dela quando enviou")),
        ("picker.title", Text("Definir fuso horário de {name}")),
        ("picker.now", Text("Agora em {city} são {time}.")),
        ("picker.hint", Text("Pesquise uma cidade, uma região, uma abreviação como EST ou um deslocamento como UTC+3.")),
        ("picker.close", Text("Fechar")),
        ("picker.search", Text("Pesquisar fusos horários")),
        ("picker.placeholder", Text("Istambul, PST, UTC+3…")),
        ("picker.list", Text("Fusos horários")),
        ("picker.empty", Text("Nenhum fuso horário corresponde a “{query}”.")),
        ("picker.you", Text("Você")),
        ("toast.set", Text("Fuso horário de {name} definido: {city}")),
        ("saved.people", Text("Pessoas")),
        ("saved.nobody", Text("Ninguém ainda. Clique com o botão direito em alguém e escolha Definir fuso horário.")),
        ("saved.change", Text("Alterar")),
        ("saved.remove", Text("Remover")),
        ("menu.set", Text("Definir fuso horário")),
        ("menu.remove", Text("Remover fuso horário")),
    ]),
    ("ru", &[
        ("diff.same", Text("то же время, что и у вас")),
        ("diff.ahead", Text("на {amount} впереди вас")),
        ("diff.behind", Text("на {amount} позади вас")),
        ("amount.h", Text("{h} ч")),
        ("amount.m", Text("{m} мин")),
        ("amount.hm", Text("{h} ч {m} мин")),
        ("settings.timeFormat", Text("Формат времени")),
        ("settings.timeFormat.description", Text("«Авто» следует языку Discord.")),
        ("settings.timeFormat.auto", Text("Авто")),
        ("settings.timeFormat.12h", Text("12-часовой (3:42 PM)")),
        ("settings.timeFormat.24h", Text("24-часовой (15:42)")),
        ("settings.chatTime", Text("Время в чате")),
        ("settings.chatTime.description", Text("Текущее время у человека или то, которое было на его часах, когда он отправил сообщение.")),
        ("settings.chatTime.current", Text("Текущее время")),
        ("settings.chatTime.sent", Text("Когда отправлено сообщение")),
        ("settings.inChat", Text("В чате")),
        ("settings.inChat.description", Text("После имени в каждом сообщении.")),
        ("settings.onProfiles", Text("В профилях")),
        ("settings.onProfiles.description", Text("Часы рядом со значками. Наведите на них курсор, чтобы увидеть время человека.")),
        ("settings.inMemberList", Text("В списке участников")),
        ("settings.inMemberList.description", Text("После каждого имени в списке участников.")),
        ("user.them", Text("этого человека")),
        ("tooltip.theirs", Text("Время у человека")),
        ("tooltip.sent", Text("Время у человека при отправке")),
        ("picker.title", Text("Часовой пояс для {name}")),
        ("picker.now", Text("Сейчас там ({city}) {time}.")),
        ("picker.hint", Text("Ищите город, регион, сокращение вроде EST или смещение вроде UTC+3.")),
        ("picker.close", Text("Закрыть")),
        ("picker.search", Text("Поиск часовых поясов")),
        ("picker.placeholder", Text("Стамбул, PST, UTC+3…")),
        ("picker.list", Text("Часовые пояса")),
        ("picker.empty", Text("Нет часовых поясов, подходящих под «{query}».")),
        ("picker.you", Text("Вы")),
        ("toast.set", Text("Часовой пояс для {name} задан: {city}")),
        ("saved.people", Text("Люди")),
        ("saved.nobody", Text("Пока никого. Нажмите правой кнопкой мыши на пользователя и выберите «Задать часовой пояс».")),
        ("saved.change", Text("Изменить")),
        ("saved.remove", Text("Удалить")),
        ("menu.set", Text("Задать часовой пояс")),
        ("menu.remove", Text("Убрать часовой пояс")),
    ]),
    ("tr", &[
        ("diff.same", Text("seninle aynı saat")),
        ("diff.ahead", Text("senden {amount} ileride")),
        ("diff.behind", Text("senden {amount} geride")),
        ("amount.h", Text("{h} sa")),
        ("amount.m", Text("{m} dk")),
        ("amount.hm", Text("{h} sa {m} dk")),
        ("settings.timeFormat", Text("Saat biçimi")),
        ("settings.timeFormat.description", Text("Otomatik, Discord'un diline uyar.")),
        ("settings.timeFormat.auto", Text("Otomatik")),
        ("settings.timeFormat.12h", Text("12 saatlik (3:42 PM)")),
        ("settings.timeFormat.24h", Text("24 saatlik (15:42)")),
        ("settings.chatTime", Text("Sohbetteki saat")),
        ("settings.chatTime.description", Text("Kişinin şu anki saati veya mesajı gönderdiği andaki saati.")),
        ("settings.chatTime.current", Text("Şu anki saat")),
        ("settings.chatTime.sent", Text("Mesajın gönderildiği an")),
        ("settings.inChat", Text("Sohbette")),
        ("settings.inChat.description", Text("Her mesajda adın yanında.")),
        ("settings.onProfiles", Text("Profillerde")),
        ("settings.onProfiles.description", Text("Rozetlerin yanında bir saat; kişinin saatini görmek için üzerine gel.")),
        ("settings.inMemberList", Text("Üye listesinde")),
        ("settings.inMemberList.description", Text("Üye listesinde her adın yanında.")),
        ("user.them", Text("bu kişi")),
        ("tooltip.theirs", Text("Kişinin saati")),
        ("tooltip.sent", Text("Gönderildiği andaki saati")),
        ("picker.title", Text("{name} için saat dilimi ayarla")),
        ("picker.now", Text("Şu an {city} için saat {time}.")),
        ("picker.hint", Text("Bir şehir, bölge, EST gibi bir kısaltma veya UTC+3 gibi bir fark ara.")),
        ("picker.close", Text("Kapat")),
        ("picker.search", Text("Saat dilimlerinde ara")),
        ("picker.placeholder", Text("İstanbul, PST, UTC+3…")),
        ("picker.list", Text("Saat dilimleri")),
        ("picker.empty", Text("“{query}” ile eşleşen saat dilimi yok.")),
        ("picker.you", Text("Sen")),
        ("toast.set", Text("{name} için saat dilimi ayarlandı: {city}")),
        ("saved.people", Text("Kişiler")),
        ("saved.nobody", Text("Henüz kimse yok. Birine sağ tıkla ve Saat Dilimi Ayarla'yı seç.")),
        ("saved.change", Text("Değiştir")),
        ("saved.remove", Text("Kaldır")),
        ("menu.set", Text("Saat Dilimi Ayarla")),
        ("menu.remove", Text("Saat Dilimini Kaldır")),
    ]),
];
