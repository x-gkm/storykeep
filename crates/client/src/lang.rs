//! The language of the interface. English texts are written where they are shown and
//! double as the keys of the Turkish ones: wrap every text in [`t`] (or [`tf`], with `{}`
//! for each value) and add it to [`TURKISH`]. A test finds the ones left out.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    En,
    Tr,
}

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Tr => "tr",
        }
    }

    /// Its own name for itself.
    pub fn name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Tr => "Türkçe",
        }
    }

    pub fn other(self) -> Lang {
        match self {
            Lang::En => Lang::Tr,
            Lang::Tr => Lang::En,
        }
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn get() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::Tr,
        _ => Lang::En,
    }
}

pub fn set(lang: Lang) {
    CURRENT.store(u8::from(lang == Lang::Tr), Ordering::Relaxed);
}

fn turkish(en: &str) -> Option<&'static str> {
    static MAP: OnceLock<HashMap<&str, &str>> = OnceLock::new();
    MAP.get_or_init(|| TURKISH.iter().copied().collect())
        .get(en)
        .copied()
}

/// `en` in the chosen language.
pub fn t(en: &'static str) -> &'static str {
    match get() {
        Lang::En => en,
        Lang::Tr => turkish(en).unwrap_or(en),
    }
}

/// Like [`t`], with the `{}`s filled in. A translation that needs them in another order
/// numbers them (`{1} … {0}`).
pub fn tf(en: &'static str, args: &[&dyn Display]) -> String {
    fill(t(en), args)
}

fn fill(template: &str, args: &[&dyn Display]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    let mut next = 0;
    while let Some(open) = rest.find('{') {
        let Some(len) = rest[open..].find('}') else {
            break;
        };
        out.push_str(&rest[..open]);
        let n = rest[open + 1..open + len].parse().unwrap_or(next);
        if let Some(arg) = args.get(n) {
            out.push_str(&arg.to_string());
        }
        next += 1;
        rest = &rest[open + len + 1..];
    }
    out + rest
}

/// An error message from the server.
pub fn server(message: &str) -> String {
    if get() == Lang::En {
        return message.to_owned();
    }
    if let Some(wait) = message.strip_prefix("too many attempts, try again in ") {
        let wait = wait
            .replace("seconds", "saniye")
            .replace("minutes", "dakika");
        return format!("çok fazla deneme oldu, {wait} sonra tekrar dene");
    }
    turkish(message).unwrap_or(message).to_owned()
}

/// Capitals, with the Turkish dotted İ.
pub fn uppercase(text: &str) -> String {
    match get() {
        Lang::En => text.to_uppercase(),
        Lang::Tr => text.replace('i', "İ").to_uppercase(),
    }
}

const TURKISH: &[(&str, &str)] = &[
    // Login
    ("Welcome back, Keeper", "Tekrar hoş geldin"),
    ("Open your memory boxes", "Anı kutularını aç"),
    ("Welcome to Your Memory Box", "Anı Kutuna Hoş Geldin"),
    ("Become a keeper of stories", "Hikâyelerin koruyucusu ol"),
    ("Username", "Kullanıcı adı"),
    ("Password", "Şifre"),
    ("Display Name (what friends see)", "Görünen ad (arkadaşların bunu görür)"),
    ("Find Name (only friends would know)", "Bulunma adı (sadece arkadaşların bilsin)"),
    (
        "There is no e-mail to reset a password with: keep it somewhere safe.",
        "Şifre e-postayla sıfırlanamıyor: şifreni güvenli bir yerde sakla.",
    ),
    (
        "Forgot your password? Whoever runs this site can give you a new one.",
        "Şifreni mi unuttun? Siteyi yöneten kişi sana yenisini verebilir.",
    ),
    ("The server can't be reached. Trying again…", "Sunucuya ulaşılamıyor. Yeniden deneniyor…"),
    // Account
    ("My account", "Hesabım"),
    ("Change password", "Şifreyi değiştir"),
    ("Current password", "Şu anki şifre"),
    ("New password", "Yeni şifre"),
    ("Other devices", "Diğer cihazlar"),
    ("Sign out everywhere else", "Diğer her yerden çıkış yap"),
    ("Signed out everywhere else.", "Diğer her yerden çıkış yapıldı."),
    ("Delete account", "Hesabı sil"),
    (
        "Deletes your boxes, notes and photos for good, also from boxes you share. Type your password to go on.",
        "Kutuların, notların ve fotoğrafların, ortak kutulardakiler dahil, kalıcı olarak silinir. Devam etmek için şifreni yaz.",
    ),
    ("Delete my account…", "Hesabımı sil…"),
    ("Yes, delete everything for good", "Evet, her şeyi kalıcı olarak sil"),
    ("Close", "Kapat"),
    (
        "Your password is changed. Other devices were signed out.",
        "Şifren değişti. Diğer cihazlardan çıkış yapıldı.",
    ),
    ("Your account is deleted", "Hesabın silindi"),
    // Connection
    ("The server took too long to answer", "Sunucu yanıt vermekte gecikti"),
    ("Reconnecting…", "Yeniden bağlanıyor…"),
    ("Reload", "Yenile"),
    ("There is a new version of Storykeep", "Storykeep'in yeni bir sürümü var"),
    ("Your boxes are out of reach", "Kutularına ulaşılamıyor"),
    (
        "They are safe, but the server can't be reached right now. Trying again…",
        "Kutuların güvende ama sunucuya şu an ulaşılamıyor. Yeniden deneniyor…",
    ),
    ("not saved yet, trying again…", "henüz kaydedilmedi, yeniden deneniyor…"),
    (
        "Friends connect with you by typing your find name exactly.",
        "Arkadaşların bulunma adını aynen yazarak seni ekler.",
    ),
    ("Create an account", "Hesap aç"),
    ("I have an account", "Hesabım var"),
    ("Open My Memory Boxes", "Anı kutularımı aç"),
    ("Save & Continue to My Boxes", "Kaydet ve kutularıma geç"),
    ("Welcome, {}!", "Hoş geldin, {}!"),
    ("Username must be {}–{} characters", "Kullanıcı adı {}–{} karakter olmalı"),
    ("Password must be at least {} characters", "Şifre en az {} karakter olmalı"),
    ("Please choose a display name", "Lütfen görünen bir ad seç"),
    ("Find name must be {}–{} characters", "Bulunma adı {}–{} karakter olmalı"),
    ("Please enter your password", "Lütfen şifreni yaz"),
    // Menu, toasts
    ("MENU", "MENÜ"),
    ("Keeper {}", "{}"),
    ("New memory box", "Yeni anı kutusu"),
    ("My boxes", "Kutularım"),
    ("Previous box", "Önceki kutu"),
    ("Next box", "Sonraki kutu"),
    ("Bigger", "Büyüt"),
    ("Smaller", "Küçült"),
    ("Back to its own size", "Kendi boyutuna döndür"),
    ("Hide friends", "Arkadaşları gizle"),
    ("Friends", "Arkadaşlar"),
    ("Recently deleted", "Son silinenler"),
    ("Hide recently deleted", "Son silinenleri gizle"),
    ("No deleted boxes", "Silinmiş kutu yok"),
    ("Deleted on {}", "Silinme tarihi: {}"),
    ("Put back", "Geri koy"),
    ("Kept for {} days", "{} gün saklanır"),
    ("Undo", "Geri al"),
    ("Log out", "Çıkış yap"),
    ("Opening your keepsakes…", "Hatıraların açılıyor…"),
    ("Your session has ended. Please log in again.", "Oturumun kapandı. Lütfen tekrar giriş yap."),
    // Boxes
    ("{} shared “{}” with you: you {}", "{} seninle “{}” kutusunu paylaştı: {}"),
    ("In “{}” you now {}", "“{}” kutusunda artık {}"),
    ("can do everything", "her şeyi yapabilirsin"),
    ("can edit everything", "her şeyi düzenleyebilirsin"),
    ("can add notes and photos", "not ve fotoğraf ekleyebilirsin"),
    ("can look inside", "içine bakabilirsin"),
    ("Created “{}”", "“{}” oluşturuldu"),
    ("Could not create the box: {}", "Kutu oluşturulamadı: {}"),
    ("Box deleted", "Kutu silindi"),
    ("“{}” is back on your table", "“{}” masana geri döndü"),
    ("Could not put it back: {}", "Geri konulamadı: {}"),
    ("Could not delete the box: {}", "Kutu silinemedi: {}"),
    ("Box taken off your table", "Kutu masandan kaldırıldı"),
    ("Could not remove the box: {}", "Kutu kaldırılamadı: {}"),
    ("Could not remember where “{}” stands: {}", "“{}” kutusunun yeri kaydedilemedi: {}"),
    ("from {}", "{} paylaştı"),
    ("{} is here", "{} şu an burada"),
    ("{} are here", "{} şu an burada"),
    ("Could not save the box: {}", "Kutu kaydedilemedi: {}"),
    ("Memory box {}", "Anı kutusu {}"),
    ("Rename", "Adını değiştir"),
    ("Close the box", "Kutuyu kapat"),
    ("Your memory box", "Senin anı kutun"),
    ("Shared by {} · {}", "{} paylaştı · {}"),
    ("saving…", "kaydediliyor…"),
    (
        "Drag the box to move it · turn it by the brass knob",
        "Taşımak için kutuyu sürükle · pirinç topuzla döndür",
    ),
    ("To the middle", "Ortaya al"),
    ("Put the box in the middle of the table", "Kutuyu masanın ortasına koy"),
    ("Add", "Ekle"),
    ("Customize", "Özelleştir"),
    ("Share", "Paylaş"),
    ("Name", "Ad"),
    ("Give the box a name to save it", "Kaydetmek için kutuya bir ad ver"),
    ("Style", "Biçim"),
    ("Classic", "Klasik"),
    ("Chest", "Sandık"),
    ("Peaked", "Çatılı"),
    ("Color & finish", "Renk ve yüzey"),
    ("Base color", "Ana renk"),
    ("Polished", "Parlak"),
    ("Brushed", "Fırçalı"),
    ("Weathered", "Eskitilmiş"),
    ("Painted tin", "Boyalı teneke"),
    ("Enamel", "Emaye"),
    ("metallic", "metal"),
    ("roughness", "pürüz"),
    ("reflectance", "yansıma"),
    ("clearcoat", "vernik"),
    ("Glow", "Işıma"),
    ("Glow color", "Işıma rengi"),
    ("strength", "güç"),
    (
        "Delete “{}” and everything inside it? You can put it back for {} days.",
        "“{}” ve içindeki her şey silinsin mi? {} gün içinde geri koyabilirsin.",
    ),
    ("Delete", "Sil"),
    ("Keep it", "Kalsın"),
    ("Delete this box…", "Bu kutuyu sil…"),
    (
        "Take “{}” off your table? {} keeps it and could share it again.",
        "“{}” masandan kaldırılsın mı? Kutu {} adlı kişide kalır, seninle yeniden paylaşabilir.",
    ),
    ("Remove", "Kaldır"),
    ("Remove from my table…", "Masamdan kaldır…"),
    ("An Empty Table", "Boş Bir Masa"),
    ("Every story needs a keeper", "Her hikâyenin bir koruyucusu olmalı"),
    (
        "Begin a memory box: a little tin for notes and photos you want to keep. \
         You can share any box with friends, and it will sit on their table too.",
        "Bir anı kutusu oluştur: saklamak istediğin notlar ve fotoğraflar için küçük bir kutu. \
         Kutularını arkadaşlarınla paylaşabilirsin, onların masasında da durur.",
    ),
    ("Begin a Memory Box", "Anı kutusu oluştur"),
    // Friends and sharing
    ("{} wants to connect", "{} seni eklemek istiyor"),
    ("{} accepted your request", "{} isteğini kabul etti"),
    ("You're now connected with {}", "{} ile artık arkadaşsınız"),
    ("Request sent to {}", "İstek gönderildi: {}"),
    ("Could not accept: {}", "Kabul edilemedi: {}"),
    ("Could not remove: {}", "Kaldırılamadı: {}"),
    ("Could not change sharing: {}", "Paylaşım değiştirilemedi: {}"),
    ("Fellow Keepers", "Arkadaşların"),
    ("Share boxes with friends", "Kutularını arkadaşlarınla paylaş"),
    ("Your find name:", "Bulunma adın:"),
    ("Copy", "Kopyala"),
    (
        "Share it with friends so they can connect with you.",
        "Arkadaşlarına ver, seni bununla ekleyebilirler.",
    ),
    ("Connect", "Ekle"),
    ("their find name", "arkadaşının bulunma adı"),
    ("Wants to connect", "Seni eklemek isteyenler"),
    ("Decline", "Reddet"),
    ("Accept", "Kabul et"),
    ("No connections yet.", "Henüz arkadaşın yok."),
    ("Loading…", "Yükleniyor…"),
    ("Keep", "Kalsın"),
    ("Remove connection", "Arkadaşlıktan çıkar"),
    ("Waiting for them", "Yanıt bekleyenler"),
    ("Cancel", "Vazgeç"),
    (
        "Friends you share this box with get the very same box on their table. \
         You choose what each of them may do.",
        "Paylaştığın arkadaşlarının masasında da bu kutunun aynısı durur. \
         Her birinin ne yapabileceğini sen seçersin.",
    ),
    (
        "Connect with someone first (Menu → Friends) to share this box.",
        "Bu kutuyu paylaşmak için önce birini ekle (Menü → Arkadaşlar).",
    ),
    ("Owner", "Sahibi"),
    ("Can edit", "Düzenler"),
    ("Can add", "Ekler"),
    ("Can look", "Bakar"),
    ("see what is inside, change nothing", "içindekileri görür, hiçbir şeyi değiştiremez"),
    (
        "add things, change their own, move anything",
        "bir şeyler ekler, kendininkini değiştirir, her şeyi taşır",
    ),
    (
        "also change or delete anything inside, and the box's name and look",
        "ayrıca içindeki her şeyi, kutunun adını ve görünümünü değiştirir",
    ),
    ("also shared with {}", "ayrıca paylaşıldı: {}"),
    // Notes and photos
    ("Note tucked into the box", "Not kutuya kondu"),
    ("Photo added", "Fotoğraf eklendi"),
    ("Could not add it: {}", "Eklenemedi: {}"),
    ("Could not save the change: {}", "Değişiklik kaydedilemedi: {}"),
    ("Taken out of the box", "Kutudan çıkarıldı"),
    ("Could not delete it: {}", "Silinemedi: {}"),
    ("Back in the box", "Kutuya geri kondu"),
    ("Could not load it: {}", "Yüklenemedi: {}"),
    ("Upload failed: {}", "Yüklenemedi: {}"),
    (
        "Log in first, then drop pictures onto a box",
        "Önce giriş yap, sonra fotoğrafları bir kutunun üstüne bırak",
    ),
    ("Drop pictures onto a box", "Fotoğrafları bir kutunun üstüne bırak"),
    ("You can only look at this box", "Bu kutuya sadece bakabilirsin"),
    ("Note in hand", "Elindeki not"),
    ("Photo in hand", "Elindeki fotoğraf"),
    ("Photo", "Fotoğraf"),
    ("Put it down", "Yerine bırak"),
    ("Put it", "Yeri"),
    ("Bottom", "Taban"),
    ("Back wall", "Arka duvar"),
    ("Front wall", "Ön duvar"),
    ("Left wall", "Sol duvar"),
    ("Right wall", "Sağ duvar"),
    ("Inside the lid", "Kapağın içi"),
    ("On the lid", "Kapağın üstü"),
    ("Straighten", "Düzelt"),
    ("Turn it square to the box", "Kutuya göre düz çevir"),
    ("Normal size", "Normal boy"),
    ("Edit", "Düzenle"),
    ("Yes, delete", "Evet, sil"),
    ("No", "Hayır"),
    (
        "Drag it to move it, onto a wall too · drag it up past the open lid \
         to put it on top (the lid shuts), off the lid's front to put it back \
         inside · drag the brass knob to turn and resize",
        "Taşımak için sürükle, duvara da asılır · açık kapağın üstünden geçirirsen \
         kapağa konur (kapak kapanır), kapağın önünden çekersen içeri döner · \
         çevirmek ve boyutlandırmak için pirinç topuzu sürükle",
    ),
    ("Title", "Başlık"),
    ("Caption", "Açıklama"),
    (
        "Somebody else changed this while you were writing. It now says:",
        "Sen yazarken başkası bunu değiştirdi. Şu an şöyle:",
    ),
    ("Save mine instead", "Benimkini kaydet"),
    ("Save", "Kaydet"),
    ("Keep theirs", "Onunki kalsın"),
    ("Opening the box…", "Kutu açılıyor…"),
    ("Try again", "Tekrar dene"),
    ("This box is still empty.", "Bu kutu henüz boş."),
    (
        "You can look at everything in this box. Click a note or a photo to pick it up.",
        "Bu kutudaki her şeye bakabilirsin. Eline almak için bir nota veya fotoğrafa tıkla.",
    ),
    (
        "This box is still empty. Tuck a note or a photo inside!",
        "Bu kutu henüz boş. İçine bir not veya fotoğraf koy!",
    ),
    ("Write a note", "Not yaz"),
    ("Title (optional)", "Başlık (isteğe bağlı)"),
    ("What memories are you keeping safe?", "Hangi anıyı saklıyorsun?"),
    ("Tuck It In", "Kutuya koy"),
    ("Add a photo", "Fotoğraf ekle"),
    ("Caption (optional)", "Açıklama (isteğe bağlı)"),
    ("Upload Photo…", "Fotoğraf yükle…"),
    ("PNG, JPEG, WebP or GIF. Large photos are made smaller.", "PNG, JPEG, WebP veya GIF. Büyük fotoğraflar küçültülür."),
    ("Could not open the file picker: {}", "Dosya seçici açılamadı: {}"),
    ("uploading {}…", "{} fotoğraf yükleniyor…"),
    ("Could not draw a note: {}", "Not çizilemedi: {}"),
    ("Image is too large ({} MiB, max {} MiB)", "Fotoğraf çok büyük ({} MiB, en çok {} MiB)"),
    ("Unsupported image type {}", "Desteklenmeyen fotoğraf türü: {}"),
    ("Delete this comment", "Bu yorumu sil"),
    ("Send", "Gönder"),
    ("Write a comment", "Yorum yaz"),
    ("Take your heart back", "Kalbini geri al"),
    ("Give it a heart", "Kalp bırak"),
    ("Nothing was deleted here", "Burada silinen bir şey yok"),
    // Places
    ("Mark a place", "Yer işaretle"),
    ("Mark a place…", "Yer işaretle…"),
    ("Place marked", "Yer işaretlendi"),
    ("Place in hand", "Elindeki yer"),
    ("Name of the place", "Yerin adı"),
    ("Put it in the box", "Kutuya koy"),
    ("Search", "Ara"),
    ("Town, address, map link or coordinates", "Şehir, adres, harita bağlantısı veya koordinat"),
    ("Where I am", "Bulunduğum yer"),
    ("Could not find out where you are", "Konumun alınamadı"),
    ("Nothing found", "Bir şey bulunamadı"),
    ("Could not search: {}", "Arama yapılamadı: {}"),
    ("Click the map to mark the place.", "Yeri işaretlemek için haritaya tıkla."),
    ("Open in Yandex Maps", "Yandex Haritalar'da aç"),
    // Time capsules and letters
    ("Capsule", "Kapsül"),
    ("Time capsule", "Zaman kapsülü"),
    ("Seal it as a letter", "Mühürlü mektup olsun"),
    ("Sealed letter", "Mühürlü mektup"),
    ("The letter is sealed", "Mektup mühürlendi"),
    ("Break the seal", "Mührü kır"),
    ("Open the capsule", "Kapsülü aç"),
    ("The capsule is sealed", "Kapsül mühürlendi"),
    ("The capsule is open", "Kapsül açıldı"),
    ("This time capsule is sealed", "Bu zaman kapsülü mühürlü"),
    ("In 2 minutes", "2 dakika sonra"),
    ("In a month", "1 ay sonra"),
    ("In a year", "1 yıl sonra"),
    ("In 10 years", "10 yıl sonra"),
    (
        "Day, month, year, hour, minute: click to type, or drag.",
        "Gün, ay, yıl, saat, dakika: yazmak için tıkla veya sürükle.",
    ),
    ("Choose a moment in the future", "Gelecekte bir zaman seç"),
    ("{} years {} days", "{} yıl {} gün"),
    ("{} days {} hours", "{} gün {} saat"),
    ("{} hours {} minutes", "{} saat {} dakika"),
    ("{} minutes {} seconds", "{} dakika {} saniye"),
    ("ready to open", "açılmaya hazır"),
    ("opens on {}", "açılış: {}"),
    ("Opens on {}", "Açılış: {}"),
    ("The time has come.", "Zamanı geldi."),
    (
        "Somebody who can add to this box may open it.",
        "Bunu, kutuya ekleme izni olan biri açabilir.",
    ),
    (
        "{} things are sealed inside. Until it is opened nobody can see or change them, its owner neither.",
        "İçinde {} şey mühürlü. Açılana kadar kimse, sahibi bile, göremez ve değiştiremez.",
    ),
    (
        "This was a time capsule. It was opened on {} and can't be sealed again.",
        "Bu bir zaman kapsülüydü. {} tarihinde açıldı, tekrar mühürlenemez.",
    ),
    (
        "Seal this box as a time capsule: what is in it stays hidden from everybody, \
         you too, until the moment you choose. It can't be opened early, and once opened \
         it can't be sealed again.",
        "Bu kutuyu zaman kapsülü olarak mühürle: içindekiler seçtiğin zamana kadar \
         senden de gizli kalır. Erken açılamaz, açıldıktan sonra da tekrar mühürlenemez.",
    ),
    ("Nobody can undo this. Seal it until {}?", "Bunu kimse geri alamaz. {} tarihine kadar mühürlensin mi?"),
    ("Yes, seal it", "Evet, mühürle"),
    ("Seal the box…", "Kutuyu mühürle…"),
    ("Your photos: {} of {} MB", "Fotoğrafların: {} / {} MB"),
    ("Delete for good", "Kalıcı olarak sil"),
    ("Deleted for good", "Kalıcı olarak silindi"),
    ("Sure?", "Emin misin?"),
    ("your space for photos is full", "fotoğraf alanın dolu; yer açmak için Son silinenler'den kalıcı olarak sil"),
    // Errors
    ("Not logged in", "Giriş yapılmamış"),
    ("Server is unreachable", "Sunucuya ulaşılamıyor"),
    ("Request failed (HTTP {})", "İstek başarısız oldu (HTTP {})"),
    // From the server
    ("not logged in", "giriş yapılmamış"),
    ("invalid username or password", "kullanıcı adı veya şifre yanlış"),
    ("that is not your password", "bu senin şifren değil"),
    ("not found", "bulunamadı"),
    ("payload too large", "dosya çok büyük"),
    ("internal server error", "sunucuda bir hata oldu"),
    ("only the box owner can do this", "bunu sadece kutunun sahibi yapabilir"),
    (
        "only the box owner and its editors can do this",
        "bunu sadece kutunun sahibi ve düzenleyebilenler yapabilir",
    ),
    ("you can only look at this box", "bu kutuya sadece bakabilirsin"),
    ("this time capsule is sealed", "bu zaman kapsülü mühürlü"),
    ("this letter is sealed", "bu mektup mühürlü"),
    ("a box can be a time capsule only once", "bir kutu yalnızca bir kez zaman kapsülü olabilir"),
    ("it is not time to open this yet", "bunu açmanın zamanı henüz gelmedi"),
    ("the opening time must be in the future", "açılış zamanı gelecekte olmalı"),
    ("the opening time is too far away", "açılış zamanı çok uzak"),
    ("there is no such place on the map", "haritada böyle bir yer yok"),
    ("you may not change this item in this box", "bunu değiştirme iznin yok"),
    ("somebody else changed this meanwhile", "bu arada başkası bunu değiştirdi"),
    ("this comment is somebody else's", "bu yorum başkasının"),
    ("this item has too many comments", "burada çok fazla yorum var"),
    ("a note needs a title or a body", "notun bir başlığı veya metni olmalı"),
    ("could not read image dimensions", "fotoğrafın boyutu okunamadı"),
    ("empty file", "dosya boş"),
    ("you can't connect with yourself", "kendini ekleyemezsin"),
    ("a connection with this user already exists", "bu kişi zaten ekli"),
    ("already connected", "zaten arkadaşsınız"),
    ("connection request already sent", "istek zaten gönderildi"),
    ("find_name is already taken", "bu bulunma adı alınmış"),
    ("username is already taken", "bu kullanıcı adı alınmış"),
    (
        "username may only contain letters, digits, '_', '.' and '-'",
        "kullanıcı adında sadece İngilizce harf, rakam, '_', '.' ve '-' olabilir",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use storykeep_shared::{BoxRole, BoxStyle, ItemSurface};

    /// The string literal starting at the `"` of `src`, unescaped as rustc does.
    fn literal(src: &str) -> String {
        let mut out = String::new();
        let mut chars = src[1..].chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => match chars.next() {
                    Some('u') => {
                        let hex: String = chars.by_ref().skip(1).take_while(|c| *c != '}').collect();
                        out.extend(char::from_u32(u32::from_str_radix(&hex, 16).unwrap()));
                    }
                    Some('\n') => while chars.next_if(|c| c.is_whitespace()).is_some() {},
                    Some('n') => out.push('\n'),
                    Some(c) => out.push(c),
                    None => {}
                },
                c => out.push(c),
            }
        }
        out
    }

    #[test]
    fn every_text_is_in_turkish() {
        let mut texts: Vec<String> = Vec::new();
        for f in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap() {
            let path = f.unwrap().path();
            if path.ends_with("lang.rs") || path.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let src = std::fs::read_to_string(&path).unwrap();
            for call in ["t(", "tf("] {
                for (i, _) in src.match_indices(call) {
                    let before = src[..i].chars().next_back();
                    let arg = src[i + call.len()..].trim_start();
                    if !before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.')
                        && arg.starts_with('"')
                    {
                        texts.push(literal(arg));
                    }
                }
            }
        }
        assert!(texts.len() > 100, "found only {}", texts.len());
        texts.extend(BoxStyle::ALL.map(|s| s.label().to_owned()));
        texts.extend(ItemSurface::ALL.map(|s| s.label().to_owned()));
        texts.extend(BoxRole::SHARED.map(|r| r.label().to_owned()));
        let missing: Vec<_> = texts.iter().filter(|t| turkish(t).is_none()).collect();
        assert!(missing.is_empty(), "no Turkish for {missing:#?}");
    }

    #[test]
    fn translations_keep_every_value() {
        let mut seen = std::collections::HashSet::new();
        for (en, tr) in TURKISH {
            assert!(seen.insert(en), "twice: {en}");
            assert_eq!(en.matches('{').count(), tr.matches('{').count(), "{en}");
        }
    }

    #[test]
    fn values_are_filled_in() {
        assert_eq!(fill("a {} b {}!", &[&1, &"x"]), "a 1 b x!");
        assert_eq!(fill("{1} {0}", &[&"a", &"b"]), "b a");
        assert_eq!(fill("no values", &[]), "no values");
    }
}
