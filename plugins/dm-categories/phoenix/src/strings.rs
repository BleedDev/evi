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
        ("settings.order", Text("Order inside categories")),
        ("settings.order.recent", Text("Latest message first, like Direct Messages")),
        ("settings.order.name", Text("By name")),
        ("settings.showCounts", Text("Show counts")),
        ("settings.showCounts.description", Text("How many DMs each category holds, next to its name.")),
        ("menu.rename", Text("Rename Category")),
        ("menu.moveUp", Text("Move Up")),
        ("menu.moveDown", Text("Move Down")),
        ("menu.new", Text("New Category")),
        ("menu.delete", Text("Delete Category")),
        ("menu.delete.subtext", Text("Its DMs go back to Direct Messages")),
        ("menu.addNew", Text("Add to New Category")),
        ("menu.addTo", Text("Add to Category")),
        ("menu.moveTo", Text("Move to Category")),
        ("menu.remove", Text("Remove from {name}")),
        ("header.aria", Text("{name} category")),
        ("header.count", Count(&[("one", "{count} DM")], "{count} DMs")),
        ("dialog.new", Text("New Category")),
        ("dialog.rename", Text("Rename Category")),
        ("dialog.close", Text("Close")),
        ("dialog.hint", Text("Categories sit above Direct Messages. Right-click any DM to add it to one.")),
        ("dialog.label", Text("Category name")),
        ("dialog.placeholder", Text("Friends, Work, Gaming…")),
        ("dialog.create", Text("Create Category")),
        ("dialog.cancel", Text("Cancel")),
        ("error.empty", Text("Give it a name")),
        ("error.taken", Text("You already have a category with that name")),
        ("error.max", Text("You can't make any more categories")),
    ]),
    ("de", &[
        ("settings.order", Text("Reihenfolge in Kategorien")),
        ("settings.order.recent", Text("Neueste Nachricht zuerst, wie bei Direktnachrichten")),
        ("settings.order.name", Text("Nach Name")),
        ("settings.showCounts", Text("Anzahl anzeigen")),
        ("settings.showCounts.description", Text("Wie viele DMs jede Kategorie enthält, neben ihrem Namen.")),
        ("menu.rename", Text("Kategorie umbenennen")),
        ("menu.moveUp", Text("Nach oben")),
        ("menu.moveDown", Text("Nach unten")),
        ("menu.new", Text("Neue Kategorie")),
        ("menu.delete", Text("Kategorie löschen")),
        ("menu.delete.subtext", Text("Ihre DMs wandern zurück zu den Direktnachrichten")),
        ("menu.addNew", Text("Zu neuer Kategorie hinzufügen")),
        ("menu.addTo", Text("Zu Kategorie hinzufügen")),
        ("menu.moveTo", Text("In Kategorie verschieben")),
        ("menu.remove", Text("Aus {name} entfernen")),
        ("header.aria", Text("Kategorie {name}")),
        ("header.count", Count(&[("one", "{count} DM")], "{count} DMs")),
        ("dialog.new", Text("Neue Kategorie")),
        ("dialog.rename", Text("Kategorie umbenennen")),
        ("dialog.close", Text("Schließen")),
        ("dialog.hint", Text("Kategorien stehen über den Direktnachrichten. Klicke eine DM mit der rechten Maustaste an, um sie einer Kategorie hinzuzufügen.")),
        ("dialog.label", Text("Kategoriename")),
        ("dialog.placeholder", Text("Freunde, Arbeit, Gaming …")),
        ("dialog.create", Text("Kategorie erstellen")),
        ("dialog.cancel", Text("Abbrechen")),
        ("error.empty", Text("Gib einen Namen ein")),
        ("error.taken", Text("Du hast bereits eine Kategorie mit diesem Namen")),
        ("error.max", Text("Du kannst keine weiteren Kategorien erstellen")),
    ]),
    ("es", &[
        ("settings.order", Text("Orden dentro de las categorías")),
        ("settings.order.recent", Text("Último mensaje primero, como en los mensajes directos")),
        ("settings.order.name", Text("Por nombre")),
        ("settings.showCounts", Text("Mostrar recuentos")),
        ("settings.showCounts.description", Text("Cuántos MD tiene cada categoría, junto a su nombre.")),
        ("menu.rename", Text("Cambiar nombre de la categoría")),
        ("menu.moveUp", Text("Subir")),
        ("menu.moveDown", Text("Bajar")),
        ("menu.new", Text("Nueva categoría")),
        ("menu.delete", Text("Eliminar categoría")),
        ("menu.delete.subtext", Text("Sus MD vuelven a Mensajes directos")),
        ("menu.addNew", Text("Añadir a una categoría nueva")),
        ("menu.addTo", Text("Añadir a categoría")),
        ("menu.moveTo", Text("Mover a categoría")),
        ("menu.remove", Text("Quitar de {name}")),
        ("header.aria", Text("Categoría {name}")),
        ("header.count", Count(&[], "{count} MD")),
        ("dialog.new", Text("Nueva categoría")),
        ("dialog.rename", Text("Cambiar nombre de la categoría")),
        ("dialog.close", Text("Cerrar")),
        ("dialog.hint", Text("Las categorías van encima de Mensajes directos. Haz clic derecho en cualquier MD para añadirlo a una.")),
        ("dialog.label", Text("Nombre de la categoría")),
        ("dialog.placeholder", Text("Amigos, Trabajo, Juegos…")),
        ("dialog.create", Text("Crear categoría")),
        ("dialog.cancel", Text("Cancelar")),
        ("error.empty", Text("Ponle un nombre")),
        ("error.taken", Text("Ya tienes una categoría con ese nombre")),
        ("error.max", Text("No puedes crear más categorías")),
    ]),
    ("fr", &[
        ("settings.order", Text("Ordre dans les catégories")),
        ("settings.order.recent", Text("Dernier message en premier, comme dans les messages privés")),
        ("settings.order.name", Text("Par nom")),
        ("settings.showCounts", Text("Afficher les compteurs")),
        ("settings.showCounts.description", Text("Le nombre de MP de chaque catégorie, à côté de son nom.")),
        ("menu.rename", Text("Renommer la catégorie")),
        ("menu.moveUp", Text("Monter")),
        ("menu.moveDown", Text("Descendre")),
        ("menu.new", Text("Nouvelle catégorie")),
        ("menu.delete", Text("Supprimer la catégorie")),
        ("menu.delete.subtext", Text("Ses MP retournent dans Messages privés")),
        ("menu.addNew", Text("Ajouter à une nouvelle catégorie")),
        ("menu.addTo", Text("Ajouter à une catégorie")),
        ("menu.moveTo", Text("Déplacer vers une catégorie")),
        ("menu.remove", Text("Retirer de {name}")),
        ("header.aria", Text("Catégorie {name}")),
        ("header.count", Count(&[], "{count} MP")),
        ("dialog.new", Text("Nouvelle catégorie")),
        ("dialog.rename", Text("Renommer la catégorie")),
        ("dialog.close", Text("Fermer")),
        ("dialog.hint", Text("Les catégories se placent au-dessus des messages privés. Fais un clic droit sur un MP pour l'ajouter à l'une d'elles.")),
        ("dialog.label", Text("Nom de la catégorie")),
        ("dialog.placeholder", Text("Amis, Travail, Jeux…")),
        ("dialog.create", Text("Créer la catégorie")),
        ("dialog.cancel", Text("Annuler")),
        ("error.empty", Text("Donne-lui un nom")),
        ("error.taken", Text("Tu as déjà une catégorie portant ce nom")),
        ("error.max", Text("Tu ne peux plus créer de catégories")),
    ]),
    ("ja", &[
        ("settings.order", Text("カテゴリ内の並び順")),
        ("settings.order.recent", Text("ダイレクトメッセージと同じく、新しいメッセージ順")),
        ("settings.order.name", Text("名前順")),
        ("settings.showCounts", Text("件数を表示")),
        ("settings.showCounts.description", Text("各カテゴリのDMの数を、名前の横に表示します。")),
        ("menu.rename", Text("カテゴリ名を変更")),
        ("menu.moveUp", Text("上へ移動")),
        ("menu.moveDown", Text("下へ移動")),
        ("menu.new", Text("新しいカテゴリ")),
        ("menu.delete", Text("カテゴリを削除")),
        ("menu.delete.subtext", Text("DMはダイレクトメッセージに戻ります")),
        ("menu.addNew", Text("新しいカテゴリに追加")),
        ("menu.addTo", Text("カテゴリに追加")),
        ("menu.moveTo", Text("カテゴリに移動")),
        ("menu.remove", Text("{name}から削除")),
        ("header.aria", Text("{name}カテゴリ")),
        ("header.count", Count(&[], "DM {count}件")),
        ("dialog.new", Text("新しいカテゴリ")),
        ("dialog.rename", Text("カテゴリ名を変更")),
        ("dialog.close", Text("閉じる")),
        ("dialog.hint", Text("カテゴリはダイレクトメッセージの上に表示されます。DMを右クリックすると、カテゴリに追加できます。")),
        ("dialog.label", Text("カテゴリ名")),
        ("dialog.placeholder", Text("友達、仕事、ゲーム…")),
        ("dialog.create", Text("カテゴリを作成")),
        ("dialog.cancel", Text("キャンセル")),
        ("error.empty", Text("名前を入力してください")),
        ("error.taken", Text("その名前のカテゴリはすでにあります")),
        ("error.max", Text("これ以上カテゴリは作成できません")),
    ]),
    ("pl", &[
        ("settings.order", Text("Kolejność w kategoriach")),
        ("settings.order.recent", Text("Najnowsza wiadomość na górze, jak w wiadomościach prywatnych")),
        ("settings.order.name", Text("Według nazwy")),
        ("settings.showCounts", Text("Pokaż liczby")),
        ("settings.showCounts.description", Text("Ile DM zawiera każda kategoria, obok jej nazwy.")),
        ("menu.rename", Text("Zmień nazwę kategorii")),
        ("menu.moveUp", Text("Przenieś w górę")),
        ("menu.moveDown", Text("Przenieś w dół")),
        ("menu.new", Text("Nowa kategoria")),
        ("menu.delete", Text("Usuń kategorię")),
        ("menu.delete.subtext", Text("Jej DM wrócą do wiadomości prywatnych")),
        ("menu.addNew", Text("Dodaj do nowej kategorii")),
        ("menu.addTo", Text("Dodaj do kategorii")),
        ("menu.moveTo", Text("Przenieś do kategorii")),
        ("menu.remove", Text("Usuń z kategorii {name}")),
        ("header.aria", Text("Kategoria {name}")),
        ("header.count", Count(&[], "{count} DM")),
        ("dialog.new", Text("Nowa kategoria")),
        ("dialog.rename", Text("Zmień nazwę kategorii")),
        ("dialog.close", Text("Zamknij")),
        ("dialog.hint", Text("Kategorie są nad wiadomościami prywatnymi. Kliknij DM prawym przyciskiem myszy, aby dodać go do kategorii.")),
        ("dialog.label", Text("Nazwa kategorii")),
        ("dialog.placeholder", Text("Znajomi, Praca, Gry…")),
        ("dialog.create", Text("Utwórz kategorię")),
        ("dialog.cancel", Text("Anuluj")),
        ("error.empty", Text("Nadaj jej nazwę")),
        ("error.taken", Text("Masz już kategorię o takiej nazwie")),
        ("error.max", Text("Nie możesz utworzyć więcej kategorii")),
    ]),
    ("pt-BR", &[
        ("settings.order", Text("Ordem dentro das categorias")),
        ("settings.order.recent", Text("Mensagem mais recente primeiro, como nas mensagens diretas")),
        ("settings.order.name", Text("Por nome")),
        ("settings.showCounts", Text("Mostrar contagens")),
        ("settings.showCounts.description", Text("Quantas DMs cada categoria tem, ao lado do nome.")),
        ("menu.rename", Text("Renomear categoria")),
        ("menu.moveUp", Text("Mover para cima")),
        ("menu.moveDown", Text("Mover para baixo")),
        ("menu.new", Text("Nova categoria")),
        ("menu.delete", Text("Excluir categoria")),
        ("menu.delete.subtext", Text("As DMs dela voltam para as mensagens diretas")),
        ("menu.addNew", Text("Adicionar a uma nova categoria")),
        ("menu.addTo", Text("Adicionar à categoria")),
        ("menu.moveTo", Text("Mover para a categoria")),
        ("menu.remove", Text("Remover de {name}")),
        ("header.aria", Text("Categoria {name}")),
        ("header.count", Count(&[("one", "{count} DM")], "{count} DMs")),
        ("dialog.new", Text("Nova categoria")),
        ("dialog.rename", Text("Renomear categoria")),
        ("dialog.close", Text("Fechar")),
        ("dialog.hint", Text("As categorias ficam acima das mensagens diretas. Clique com o botão direito em qualquer DM para adicioná-la a uma.")),
        ("dialog.label", Text("Nome da categoria")),
        ("dialog.placeholder", Text("Amigos, Trabalho, Jogos…")),
        ("dialog.create", Text("Criar categoria")),
        ("dialog.cancel", Text("Cancelar")),
        ("error.empty", Text("Dê um nome a ela")),
        ("error.taken", Text("Você já tem uma categoria com esse nome")),
        ("error.max", Text("Você não pode criar mais categorias")),
    ]),
    ("ru", &[
        ("settings.order", Text("Порядок внутри категорий")),
        ("settings.order.recent", Text("Сначала последние сообщения, как в личных сообщениях")),
        ("settings.order.name", Text("По имени")),
        ("settings.showCounts", Text("Показывать количество")),
        ("settings.showCounts.description", Text("Сколько ЛС в каждой категории, рядом с её названием.")),
        ("menu.rename", Text("Переименовать категорию")),
        ("menu.moveUp", Text("Переместить вверх")),
        ("menu.moveDown", Text("Переместить вниз")),
        ("menu.new", Text("Новая категория")),
        ("menu.delete", Text("Удалить категорию")),
        ("menu.delete.subtext", Text("Её ЛС вернутся в личные сообщения")),
        ("menu.addNew", Text("Добавить в новую категорию")),
        ("menu.addTo", Text("Добавить в категорию")),
        ("menu.moveTo", Text("Переместить в категорию")),
        ("menu.remove", Text("Убрать из категории «{name}»")),
        ("header.aria", Text("Категория «{name}»")),
        ("header.count", Count(&[], "ЛС: {count}")),
        ("dialog.new", Text("Новая категория")),
        ("dialog.rename", Text("Переименовать категорию")),
        ("dialog.close", Text("Закрыть")),
        ("dialog.hint", Text("Категории расположены над личными сообщениями. Нажмите на ЛС правой кнопкой мыши, чтобы добавить его в категорию.")),
        ("dialog.label", Text("Название категории")),
        ("dialog.placeholder", Text("Друзья, Работа, Игры…")),
        ("dialog.create", Text("Создать категорию")),
        ("dialog.cancel", Text("Отмена")),
        ("error.empty", Text("Введите название")),
        ("error.taken", Text("Категория с таким названием уже есть")),
        ("error.max", Text("Больше категорий создать нельзя")),
    ]),
    ("tr", &[
        ("settings.order", Text("Kategorilerin içindeki sıralama")),
        ("settings.order.recent", Text("Direkt Mesajlar gibi en yeni mesaj önce")),
        ("settings.order.name", Text("Ada göre")),
        ("settings.showCounts", Text("Sayıları göster")),
        ("settings.showCounts.description", Text("Her kategoride kaç DM olduğunu adının yanında gösterir.")),
        ("menu.rename", Text("Kategoriyi Yeniden Adlandır")),
        ("menu.moveUp", Text("Yukarı Taşı")),
        ("menu.moveDown", Text("Aşağı Taşı")),
        ("menu.new", Text("Yeni Kategori")),
        ("menu.delete", Text("Kategoriyi Sil")),
        ("menu.delete.subtext", Text("DM'leri Direkt Mesajlar'a geri döner")),
        ("menu.addNew", Text("Yeni Kategoriye Ekle")),
        ("menu.addTo", Text("Kategoriye Ekle")),
        ("menu.moveTo", Text("Kategoriye Taşı")),
        ("menu.remove", Text("{name} kategorisinden çıkar")),
        ("header.aria", Text("{name} kategorisi")),
        ("header.count", Count(&[], "{count} DM")),
        ("dialog.new", Text("Yeni Kategori")),
        ("dialog.rename", Text("Kategoriyi Yeniden Adlandır")),
        ("dialog.close", Text("Kapat")),
        ("dialog.hint", Text("Kategoriler Direkt Mesajlar'ın üstünde yer alır. Bir kategoriye eklemek için herhangi bir DM'ye sağ tıkla.")),
        ("dialog.label", Text("Kategori adı")),
        ("dialog.placeholder", Text("Arkadaşlar, İş, Oyun…")),
        ("dialog.create", Text("Kategori Oluştur")),
        ("dialog.cancel", Text("İptal")),
        ("error.empty", Text("Bir ad ver")),
        ("error.taken", Text("Bu ada sahip bir kategorin zaten var")),
        ("error.max", Text("Daha fazla kategori oluşturamazsın")),
    ]),
];
