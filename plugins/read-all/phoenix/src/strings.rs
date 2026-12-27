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
        ("settings.includeDms", Text("Include DMs")),
        ("settings.includeDms.description", Text("Also mark direct messages and group DMs as read.")),
        ("settings.showButton", Text("Server list button")),
        ("settings.showButton.description", Text("A button above your servers, shown while anything is unread.")),
        ("settings.contextMenu", Text("Server menu item")),
        ("settings.contextMenu.description", Text("\"Mark All Servers as Read\" when you right-click a server.")),
        ("error.stores", Text("Couldn't find Discord's read state stores")),
        ("error.failed", Text("Couldn't mark everything as read")),
        ("summary.none", Text("Nothing to mark: everything is already read")),
        ("summary.channels", Count(&[("one", "{count} channel")], "{count} channels")),
        ("summary.servers", Count(&[("one", "{count} server")], "{count} servers")),
        ("summary.done", Text("Marked {channels} as read")),
        ("summary.doneInServers", Text("Marked {channels} in {servers} as read")),
        ("button.label", Count(&[("one", "Mark {count} channel as read")], "Mark {count} channels as read")),
        ("command.description", Text("Mark every server as read")),
        ("menu.markAll", Text("Mark All Servers as Read")),
    ]),
    ("de", &[
        ("settings.includeDms", Text("Direktnachrichten einbeziehen")),
        ("settings.includeDms.description", Text("Markiert auch Direktnachrichten und Gruppenchats als gelesen.")),
        ("settings.showButton", Text("Button in der Serverliste")),
        ("settings.showButton.description", Text("Ein Button über deinen Servern, der erscheint, solange etwas ungelesen ist.")),
        ("settings.contextMenu", Text("Eintrag im Servermenü")),
        ("settings.contextMenu.description", Text("„Alle Server als gelesen markieren“, wenn du einen Server mit der rechten Maustaste anklickst.")),
        ("error.stores", Text("Discords Lesestatus-Speicher wurden nicht gefunden")),
        ("error.failed", Text("Es konnte nicht alles als gelesen markiert werden")),
        ("summary.none", Text("Nichts zu markieren: Alles ist bereits gelesen")),
        ("summary.channels", Count(&[("one", "{count} Kanal")], "{count} Kanäle")),
        ("summary.servers", Count(&[("one", "{count} Server")], "{count} Servern")),
        ("summary.done", Text("{channels} als gelesen markiert")),
        ("summary.doneInServers", Text("{channels} auf {servers} als gelesen markiert")),
        ("button.label", Count(&[("one", "{count} Kanal als gelesen markieren")], "{count} Kanäle als gelesen markieren")),
        ("command.description", Text("Alle Server als gelesen markieren")),
        ("menu.markAll", Text("Alle Server als gelesen markieren")),
    ]),
    ("es", &[
        ("settings.includeDms", Text("Incluir MD")),
        ("settings.includeDms.description", Text("También marca como leídos los mensajes directos y los grupos de MD.")),
        ("settings.showButton", Text("Botón en la lista de servidores")),
        ("settings.showButton.description", Text("Un botón sobre tus servidores, visible mientras haya algo sin leer.")),
        ("settings.contextMenu", Text("Opción en el menú del servidor")),
        ("settings.contextMenu.description", Text("«Marcar todos los servidores como leídos» al hacer clic derecho en un servidor.")),
        ("error.stores", Text("No se encontraron los almacenes de estado de lectura de Discord")),
        ("error.failed", Text("No se pudo marcar todo como leído")),
        ("summary.none", Text("Nada que marcar: todo ya está leído")),
        ("summary.channels", Count(&[("one", "{count} canal")], "{count} canales")),
        ("summary.servers", Count(&[("one", "{count} servidor")], "{count} servidores")),
        ("summary.done", Text("Se marcaron como leídos {channels}")),
        ("summary.doneInServers", Text("Se marcaron como leídos {channels} en {servers}")),
        ("button.label", Count(&[("one", "Marcar {count} canal como leído")], "Marcar {count} canales como leídos")),
        ("command.description", Text("Marcar todos los servidores como leídos")),
        ("menu.markAll", Text("Marcar todos los servidores como leídos")),
    ]),
    ("fr", &[
        ("settings.includeDms", Text("Inclure les MP")),
        ("settings.includeDms.description", Text("Marque aussi comme lus les messages privés et les groupes privés.")),
        ("settings.showButton", Text("Bouton dans la liste des serveurs")),
        ("settings.showButton.description", Text("Un bouton au-dessus de tes serveurs, affiché tant qu'il reste des messages non lus.")),
        ("settings.contextMenu", Text("Option du menu du serveur")),
        ("settings.contextMenu.description", Text("« Marquer tous les serveurs comme lus » quand tu fais un clic droit sur un serveur.")),
        ("error.stores", Text("Impossible de trouver les stores d'état de lecture de Discord")),
        ("error.failed", Text("Impossible de tout marquer comme lu")),
        ("summary.none", Text("Rien à marquer : tout est déjà lu")),
        ("summary.channels", Count(&[("one", "{count} salon")], "{count} salons")),
        ("summary.servers", Count(&[("one", "{count} serveur")], "{count} serveurs")),
        ("summary.done", Text("Marquage terminé : {channels}")),
        ("summary.doneInServers", Text("Marquage terminé : {channels} sur {servers}")),
        ("button.label", Count(&[("one", "Marquer {count} salon comme lu")], "Marquer {count} salons comme lus")),
        ("command.description", Text("Marquer tous les serveurs comme lus")),
        ("menu.markAll", Text("Marquer tous les serveurs comme lus")),
    ]),
    ("ja", &[
        ("settings.includeDms", Text("DM も含める")),
        ("settings.includeDms.description", Text("ダイレクトメッセージとグループ DM も既読にします。")),
        ("settings.showButton", Text("サーバーリストのボタン")),
        ("settings.showButton.description", Text("未読があるあいだ、サーバーの上にボタンを表示します。")),
        ("settings.contextMenu", Text("サーバーメニューの項目")),
        ("settings.contextMenu.description", Text("サーバーを右クリックしたときに「すべてのサーバーを既読にする」を表示します。")),
        ("error.stores", Text("Discord の既読状態ストアが見つかりませんでした")),
        ("error.failed", Text("すべてを既読にできませんでした")),
        ("summary.none", Text("既読にするものはありません。すべて既読です")),
        ("summary.channels", Count(&[], "{count} 件のチャンネル")),
        ("summary.servers", Count(&[], "{count} 個のサーバー")),
        ("summary.done", Text("{channels}を既読にしました")),
        ("summary.doneInServers", Text("{servers}の{channels}を既読にしました")),
        ("button.label", Count(&[], "{count} 件のチャンネルを既読にする")),
        ("command.description", Text("すべてのサーバーを既読にする")),
        ("menu.markAll", Text("すべてのサーバーを既読にする")),
    ]),
    ("pl", &[
        ("settings.includeDms", Text("Uwzględnij wiadomości prywatne")),
        ("settings.includeDms.description", Text("Oznacza jako przeczytane także wiadomości prywatne i grupy prywatne.")),
        ("settings.showButton", Text("Przycisk na liście serwerów")),
        ("settings.showButton.description", Text("Przycisk nad serwerami, widoczny, dopóki coś jest nieprzeczytane.")),
        ("settings.contextMenu", Text("Pozycja w menu serwera")),
        ("settings.contextMenu.description", Text("„Oznacz wszystkie serwery jako przeczytane” po kliknięciu serwera prawym przyciskiem myszy.")),
        ("error.stores", Text("Nie znaleziono magazynów stanu odczytu Discorda")),
        ("error.failed", Text("Nie udało się oznaczyć wszystkiego jako przeczytane")),
        ("summary.none", Text("Nie ma czego oznaczać: wszystko jest już przeczytane")),
        ("summary.channels", Count(&[("one", "{count} kanał"), ("few", "{count} kanały"), ("many", "{count} kanałów")], "{count} kanału")),
        ("summary.servers", Count(&[("one", "{count} serwer"), ("few", "{count} serwery"), ("many", "{count} serwerów")], "{count} serwera")),
        ("summary.done", Text("Oznaczono jako przeczytane: {channels}")),
        ("summary.doneInServers", Text("Oznaczono jako przeczytane: {channels} ({servers})")),
        ("button.label", Count(&[("one", "Oznacz {count} kanał jako przeczytany"), ("few", "Oznacz {count} kanały jako przeczytane"), ("many", "Oznacz {count} kanałów jako przeczytane")], "Oznacz {count} kanału jako przeczytane")),
        ("command.description", Text("Oznacz wszystkie serwery jako przeczytane")),
        ("menu.markAll", Text("Oznacz wszystkie serwery jako przeczytane")),
    ]),
    ("pt-BR", &[
        ("settings.includeDms", Text("Incluir DMs")),
        ("settings.includeDms.description", Text("Também marca como lidas as mensagens diretas e os grupos de DM.")),
        ("settings.showButton", Text("Botão na lista de servidores")),
        ("settings.showButton.description", Text("Um botão acima dos seus servidores, exibido enquanto houver algo não lido.")),
        ("settings.contextMenu", Text("Item no menu do servidor")),
        ("settings.contextMenu.description", Text("“Marcar todos os servidores como lidos” ao clicar com o botão direito em um servidor.")),
        ("error.stores", Text("Não foi possível encontrar os armazenamentos de leitura do Discord")),
        ("error.failed", Text("Não foi possível marcar tudo como lido")),
        ("summary.none", Text("Nada para marcar: tudo já foi lido")),
        ("summary.channels", Count(&[("one", "{count} canal")], "{count} canais")),
        ("summary.servers", Count(&[("one", "{count} servidor")], "{count} servidores")),
        ("summary.done", Text("Marcados como lidos: {channels}")),
        ("summary.doneInServers", Text("Marcados como lidos: {channels} em {servers}")),
        ("button.label", Count(&[("one", "Marcar {count} canal como lido")], "Marcar {count} canais como lidos")),
        ("command.description", Text("Marcar todos os servidores como lidos")),
        ("menu.markAll", Text("Marcar todos os servidores como lidos")),
    ]),
    ("ru", &[
        ("settings.includeDms", Text("Включить личные сообщения")),
        ("settings.includeDms.description", Text("Также отмечать прочитанными личные сообщения и групповые чаты.")),
        ("settings.showButton", Text("Кнопка в списке серверов")),
        ("settings.showButton.description", Text("Кнопка над серверами, которая появляется, пока есть непрочитанное.")),
        ("settings.contextMenu", Text("Пункт в меню сервера")),
        ("settings.contextMenu.description", Text("«Отметить все серверы прочитанными» при щелчке правой кнопкой мыши по серверу.")),
        ("error.stores", Text("Не удалось найти хранилища состояния прочтения Discord")),
        ("error.failed", Text("Не удалось отметить всё прочитанным")),
        ("summary.none", Text("Отмечать нечего: всё уже прочитано")),
        ("summary.channels", Count(&[("one", "{count} канал"), ("few", "{count} канала"), ("many", "{count} каналов")], "{count} канала")),
        ("summary.servers", Count(&[("one", "{count} сервер"), ("few", "{count} сервера"), ("many", "{count} серверов")], "{count} сервера")),
        ("summary.done", Text("Отмечено прочитанным: {channels}")),
        ("summary.doneInServers", Text("Отмечено прочитанным: {channels} ({servers})")),
        ("button.label", Count(&[("one", "Отметить {count} канал прочитанным"), ("few", "Отметить {count} канала прочитанными"), ("many", "Отметить {count} каналов прочитанными")], "Отметить {count} канала прочитанными")),
        ("command.description", Text("Отметить все серверы прочитанными")),
        ("menu.markAll", Text("Отметить все серверы прочитанными")),
    ]),
    ("tr", &[
        ("settings.includeDms", Text("DM'leri de dahil et")),
        ("settings.includeDms.description", Text("Direkt mesajları ve grup DM'lerini de okundu olarak işaretler.")),
        ("settings.showButton", Text("Sunucu listesi düğmesi")),
        ("settings.showButton.description", Text("Okunmamış bir şey olduğu sürece sunucularının üstünde görünen bir düğme.")),
        ("settings.contextMenu", Text("Sunucu menüsü öğesi")),
        ("settings.contextMenu.description", Text("Bir sunucuya sağ tıkladığında \"Tüm Sunucuları Okundu Olarak İşaretle\".")),
        ("error.stores", Text("Discord'un okuma durumu depoları bulunamadı")),
        ("error.failed", Text("Her şey okundu olarak işaretlenemedi")),
        ("summary.none", Text("İşaretlenecek bir şey yok: her şey zaten okundu")),
        ("summary.channels", Count(&[("one", "{count} kanal")], "{count} kanal")),
        ("summary.servers", Count(&[("one", "{count} sunucu")], "{count} sunucu")),
        ("summary.done", Text("{channels} okundu olarak işaretlendi")),
        ("summary.doneInServers", Text("{servers} içindeki {channels} okundu olarak işaretlendi")),
        ("button.label", Count(&[("one", "{count} kanalı okundu olarak işaretle")], "{count} kanalı okundu olarak işaretle")),
        ("command.description", Text("Tüm sunucuları okundu olarak işaretle")),
        ("menu.markAll", Text("Tüm Sunucuları Okundu Olarak İşaretle")),
    ]),
];
