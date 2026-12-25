//! What people see in Telegram: the bot's profile (description shown in
//! an empty chat, short description, command menu), the /start welcome,
//! and who may use the bot at all. Every user-facing string exists in
//! `en` and `id`.

use guss_core::people::Role;
use teloxide::prelude::*;
use teloxide::types::BotCommand;

/// Who may talk to the bot. A Telegram bot is public by username, and
/// every message writes to the shop's books, so once an owner or any
/// allowed id is configured everyone else is refused.
#[derive(Debug, Clone, Default)]
pub struct TelegramAccess {
    pub owner_chat_id: Option<i64>,
    /// Can approve voids and see longer reports (Friday's chain of command).
    pub manager_user_ids: Vec<i64>,
    /// Staff: record entries and see today's report.
    pub allowed_user_ids: Vec<i64>,
    /// Only people Friday knows (the shared Guss): with no ids set this is
    /// still closed, and Friday being unreachable refuses everyone.
    pub friday_only: bool,
}

impl TelegramAccess {
    pub fn is_open(&self) -> bool {
        !self.friday_only
            && self.owner_chat_id.is_none()
            && self.manager_user_ids.is_empty()
            && self.allowed_user_ids.is_empty()
    }

    /// A user's role, or None if they may not use the bot. An open bot
    /// (nothing configured yet) treats everyone as the owner: that's the
    /// one person setting it up.
    pub fn role_of(&self, user_id: i64) -> Option<Role> {
        if self.is_open() || self.owner_chat_id == Some(user_id) {
            Some(Role::Owner)
        } else if self.manager_user_ids.contains(&user_id) {
            Some(Role::Manager)
        } else if self.allowed_user_ids.contains(&user_id) {
            Some(Role::Staff)
        } else {
            None
        }
    }

    pub fn allows(&self, user_id: i64) -> bool {
        self.role_of(user_id).is_some()
    }

    /// Chats that hear about void requests: the owner and managers.
    pub fn approver_chats(&self) -> Vec<i64> {
        self.owner_chat_id
            .into_iter()
            .chain(self.manager_user_ids.iter().copied())
            .collect()
    }

    /// Parses "123, 456" (the env form); returns the ids and any entries
    /// that weren't numbers.
    pub fn parse_ids(raw: &str) -> (Vec<i64>, Vec<String>) {
        let mut ids = Vec::new();
        let mut bad = Vec::new();
        for part in raw
            .split([',', ' ', ';'])
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            match part.parse::<i64>() {
                Ok(id) => ids.push(id),
                Err(_) => bad.push(part.to_string()),
            }
        }
        (ids, bad)
    }
}

/// A slash command, with any "@botname" suffix stripped.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Start,
    Help,
    Report(Option<String>),
    Undo,
    MyId,
    History,
    /// "/void 12 double entry": the entry number and the reason.
    Void(Option<String>),
    Pending,
    Approve(Option<String>),
    Reject(Option<String>),
    /// Link this Telegram account to the person's Friday account.
    Link,
    /// "/paylink John": a Paystack link for everything John owes.
    PayLink(Option<String>),
    /// "/retry 12": send entry 12 to Friday again (it was stopped).
    Retry(Option<String>),
    /// "/switch": which business to work in, for someone linked to several
    /// on the shared Guss; "/switch <id>" picks one (from the buttons).
    Switch(Option<String>),
    /// "/start link-<code>": the one-tap link from Friday (plan 16.2).
    StartLink(String),
    /// Opens the scanner (plan 16.3).
    Scan,
    /// "/print A12" reprints a receipt on the till; "/print any note" prints
    /// the note. The till open on the shop's PC does it (a bot can't reach USB).
    Print(Option<String>),
    /// Opens the till's cash drawer (managers only; Friday checks).
    Drawer,
    /// Yes to a stashed pack write (the key from its button).
    Confirm(Option<String>),
    /// No to it.
    Cancel(Option<String>),
    Unknown,
}

pub fn parse_command(text: &str) -> Option<Command> {
    let text = text.trim();
    let rest = text.strip_prefix('/')?;
    let mut parts = rest.splitn(2, char::is_whitespace);
    let word = parts.next()?.split('@').next()?.to_lowercase();
    let arg = parts
        .next()
        .map(|a| a.trim().to_string())
        .filter(|a| !a.is_empty());
    Some(match word.as_str() {
        "start" => match arg.as_deref().and_then(|a| a.strip_prefix("link-")) {
            Some(code) if !code.is_empty() => Command::StartLink(code.to_string()),
            _ => Command::Start,
        },
        "help" | "bantuan" => Command::Help,
        "report" | "laporan" => Command::Report(arg),
        "undo" | "batal" => Command::Undo,
        "myid" | "idsaya" => Command::MyId,
        "history" | "riwayat" => Command::History,
        "void" | "hapus" => Command::Void(arg),
        "pending" | "menunggu" => Command::Pending,
        "approve" | "setujui" => Command::Approve(arg),
        "reject" | "tolak" => Command::Reject(arg),
        "link" | "tautkan" => Command::Link,
        "paylink" | "tautanbayar" | "kiungo" => Command::PayLink(arg),
        "retry" | "kirimulang" | "tumatena" => Command::Retry(arg),
        "switch" | "ganti" | "badili" => Command::Switch(arg),
        "scan" | "pindai" | "skani" => Command::Scan,
        "print" | "cetak" | "chapa" => Command::Print(arg),
        "drawer" | "laci" | "droo" => Command::Drawer,
        // The Yes/No buttons under a pack write (telegram_menu::confirm).
        "yes" => Command::Confirm(arg),
        "no" => Command::Cancel(arg),
        _ => Command::Unknown,
    })
}

/// "/report", "/report month", "/report last month" (and Indonesian,
/// Swahili) -> report window; no word = today.
pub fn report_window(arg: Option<&str>) -> Option<guss_core::store::TimeWindow> {
    match arg.map(str::trim).filter(|a| !a.is_empty()) {
        None => Some(guss_core::store::TimeWindow::Day),
        Some(word) => guss_core::store::TimeWindow::parse(word),
    }
}

/// "12 double entry" -> (12, "double entry"); "#12" works too.
pub fn number_and_rest(arg: Option<&str>) -> Option<(i64, String)> {
    let arg = arg?.trim();
    let mut parts = arg.splitn(2, char::is_whitespace);
    let number = parts.next()?.trim_start_matches('#').parse().ok()?;
    Some((number, parts.next().unwrap_or("").trim().to_string()))
}

pub fn link_code(language: &str, code: &str) -> String {
    if is_id(language) {
        format!(
            "Kode Anda: {code}\n\nBuka Friday: Aplikasi & integrasi, Guss, Tautkan Telegram, lalu \
             masukkan kode ini dalam 30 menit. Setelah itu peran Anda di Friday berlaku di sini."
        )
    } else if is_sw(language) {
        format!(
            "Nambari yako: {code}\n\nFungua Friday: Programu na miunganisho, Guss, Unganisha Telegram, \
             kisha uiweke ndani ya dakika 30. Baada ya hapo jukumu lako la Friday litatumika hapa."
        )
    } else {
        format!(
            "Your code: {code}\n\nOpen Friday: Apps & integrations, Guss, Link your Telegram, and \
             enter it within 30 minutes. After that your Friday role applies here."
        )
    }
}

pub fn link_unavailable(language: &str) -> String {
    if is_id(language) {
        "Guss ini belum terhubung ke Friday.".to_string()
    } else if is_sw(language) {
        "Guss hii haijaunganishwa na Friday.".to_string()
    } else {
        "This Guss isn't connected to Friday.".to_string()
    }
}

pub fn link_failed(language: &str) -> String {
    if is_id(language) {
        "Tidak bisa mengambil kode dari Friday sekarang. Coba lagi sebentar lagi.".to_string()
    } else if is_sw(language) {
        "Imeshindikana kupata nambari kutoka Friday sasa hivi. Jaribu tena baada ya dakika moja."
            .to_string()
    } else {
        "Couldn't get a code from Friday right now. Try again in a minute.".to_string()
    }
}

/// Refusal when Friday decides who may use Guss and this person isn't
/// linked (or is a viewer there).
pub fn link_first(language: &str, business: &str) -> String {
    if is_id(language) {
        format!(
            "Halo! Ini asisten toko {business}. Kirim /link untuk menautkan akun Friday Anda dulu."
        )
    } else if is_sw(language) {
        format!(
            "Habari! Huyu ni msaidizi wa duka la {business}. Tuma /link kwanza kuunganisha akaunti yako ya Friday."
        )
    } else {
        format!(
            "Hi! This is {business}'s shop assistant. Send /link to connect your Friday account first."
        )
    }
}

pub fn role_cant_use_guss(language: &str) -> String {
    if is_id(language) {
        "Akun Telegram Anda sudah tertaut, tetapi peran Anda di Friday (hanya lihat) tidak bisa memakai Guss. \
         Minta pemilik mengubah peran Anda di Friday."
            .into()
    } else if is_sw(language) {
        "Telegram yako imeunganishwa, lakini jukumu lako la Friday (kuangalia tu) haliwezi kutumia Guss. \
         Mwombe mwenye duka abadilishe jukumu lako kwenye Friday."
            .into()
    } else {
        "Your Telegram is linked, but your Friday role (view only) can't use Guss. \
         Ask the owner to change your role in Friday."
            .into()
    }
}

/// "/start link-…" worked: the person's chat is linked to their Friday.
/// "Linked!", then up to three things this person can try first (from their
/// packs: what they may do), and the buttons below do the rest. The last step
/// of the guided setup that starts in Friday Host.
pub fn linked_ok(language: &str, business: &str, packs: Packs) -> String {
    let mut tries: Vec<&str> = Vec::new();
    if packs.sell {
        tries.push(pick_text(
            language,
            "sold 2 bread at 60",
            "terjual 2 roti 6000",
            "nimeuza mkate 2 kwa 60",
        ));
    }
    if packs.hospitality {
        tries.push(pick_text(language, "what's sold out?", "habis", "imeisha"));
    }
    if packs.properties {
        tries.push(pick_text(
            language,
            "who hasn't paid rent?",
            "sewa belum dibayar",
            "nani hajalipa kodi",
        ));
    }
    if packs.stock_in {
        tries.push(pick_text(
            language,
            "bought 10 sugar at 150",
            "beli 10 gula 15000",
            "nimenunua sukari 10 kwa 150",
        ));
    }
    if packs.money {
        tries.push(pick_text(
            language,
            "how are we doing?",
            "bagaimana usaha kita",
            "habari ya biashara",
        ));
    }
    tries.truncate(3);
    let head = if is_id(language) {
        format!("Tertaut ke {business}! Coba kirim:")
    } else if is_sw(language) {
        format!("Imeunganishwa na {business}! Jaribu kutuma:")
    } else {
        format!("Linked to {business}! Try sending:")
    };
    let tail = pick_text(
        language,
        "Or tap a button below. /help shows everything.",
        "Atau ketuk tombol di bawah. /help menampilkan semuanya.",
        "Au gusa kitufe hapa chini. /help inaonyesha kila kitu.",
    );
    let lines: Vec<String> = tries.iter().map(|t| format!("• {t}")).collect();
    format!(
        "{head}
{}
{tail}",
        lines.join(
            "
"
        )
    )
}

/// "/start link-…" didn't work; `why` is Friday's reason.
pub fn linked_failed(language: &str, why: &str) -> String {
    if is_id(language) {
        format!("Belum tertaut: {why}")
    } else if is_sw(language) {
        format!("Haijaunganishwa: {why}")
    } else {
        format!("Not linked: {why}")
    }
}

pub fn retry_usage(language: &str) -> String {
    if is_id(language) {
        "Tulis nomor catatan: /retry 12. Nomor ada di /history.".into()
    } else if is_sw(language) {
        "Andika nambari ya rekodi: /retry 12. Nambari ziko kwenye /history.".into()
    } else {
        "Say which entry: /retry 12. The numbers are in /history.".into()
    }
}

pub fn void_usage(language: &str) -> String {
    if is_id(language) {
        "Tulis nomor catatan dan alasannya, misalnya: /void 12 tercatat dua kali. Nomor ada di /history."
            .to_string()
    } else if is_sw(language) {
        "Andika nambari ya rekodi na sababu, kwa mfano: /void 12 imerekodiwa mara mbili. Nambari ziko kwenye /history."
            .to_string()
    } else {
        "Give the entry number and why, e.g. /void 12 recorded twice. Numbers are in /history."
            .to_string()
    }
}

pub fn decide_usage(language: &str) -> String {
    if is_id(language) {
        "Tulis nomor permintaan, misalnya /approve 3. Lihat /pending.".to_string()
    } else if is_sw(language) {
        "Andika nambari ya ombi, kwa mfano /approve 3. Angalia /pending.".to_string()
    } else {
        "Give the request number, e.g. /approve 3. See /pending.".to_string()
    }
}

fn is_id(language: &str) -> bool {
    language == "id"
}

fn is_sw(language: &str) -> bool {
    language == "sw"
}

pub fn welcome(language: &str, business: &str, first_name: &str) -> String {
    if is_id(language) {
        format!(
            "Halo {first_name}! Saya asisten toko {business}.\n\n{}",
            help(language)
        )
    } else if is_sw(language) {
        format!(
            "Habari {first_name}! Mimi ni msaidizi wa duka la {business}.\n\n{}",
            help(language)
        )
    } else {
        format!(
            "Hi {first_name}! I'm {business}'s shop assistant.\n\n{}",
            help(language)
        )
    }
}

pub fn paylink_pick(language: &str) -> String {
    if is_id(language) {
        "Pilih pelanggan untuk dikirimi tautan bayar:".into()
    } else if is_sw(language) {
        "Chagua mteja wa kumtumia kiungo cha malipo:".into()
    } else {
        "Who gets a pay link? Tap one:".into()
    }
}

pub fn nobody_owes(language: &str) -> String {
    if is_id(language) {
        "Tidak ada pelanggan yang berutang.".into()
    } else if is_sw(language) {
        "Hakuna mteja anayedaiwa.".into()
    } else {
        "Nobody owes anything.".into()
    }
}

pub fn did_you_mean(language: &str, typed: &str) -> String {
    if is_id(language) {
        format!("Tidak ada \"{typed}\" yang berutang. Maksud Anda:")
    } else if is_sw(language) {
        format!("Hakuna \"{typed}\" anayedaiwa. Ulimaanisha:")
    } else {
        format!("No \"{typed}\" owes anything. Did you mean:")
    }
}

pub fn button_expired(language: &str) -> String {
    if is_id(language) {
        "Tombol itu sudah tidak berlaku. Kirim perintahnya lagi.".into()
    } else if is_sw(language) {
        "Kitufe hicho kimeisha muda. Tuma amri tena.".into()
    } else {
        "That button has expired. Send the command again.".into()
    }
}

/// The report's periods as (button, /report word).
pub fn report_periods(language: &str) -> Vec<(&'static str, &'static str)> {
    if is_id(language) {
        vec![
            ("Hari ini", "today"),
            ("Minggu ini", "week"),
            ("Bulan ini", "month"),
            ("Bulan lalu", "lastmonth"),
        ]
    } else if is_sw(language) {
        vec![
            ("Leo", "today"),
            ("Wiki hii", "week"),
            ("Mwezi huu", "month"),
            ("Mwezi uliopita", "lastmonth"),
        ]
    } else {
        vec![
            ("Today", "today"),
            ("This week", "week"),
            ("This month", "month"),
            ("Last month", "lastmonth"),
        ]
    }
}

pub fn yes_no(language: &str) -> (&'static str, &'static str) {
    if is_id(language) {
        ("Ya", "Tidak")
    } else if is_sw(language) {
        ("Ndiyo", "Hapana")
    } else {
        ("Yes", "No")
    }
}

pub fn dropped_write(language: &str) -> String {
    if is_id(language) {
        "Baik, tidak ada yang diubah.".into()
    } else if is_sw(language) {
        "Sawa, hakuna kilichobadilishwa.".into()
    } else {
        "OK, nothing changed.".into()
    }
}

pub fn approve_reject(language: &str) -> (&'static str, &'static str) {
    if is_id(language) {
        ("Setujui", "Tolak")
    } else if is_sw(language) {
        ("Kubali", "Kataa")
    } else {
        ("Approve", "Reject")
    }
}

pub fn paylink_usage(language: &str) -> String {
    if is_id(language) {
        "Tulis nama pelanggan: /paylink Budi".into()
    } else if is_sw(language) {
        "Andika jina la mteja: /paylink Juma".into()
    } else {
        "Say whose: /paylink John".into()
    }
}

/// The reply to "/paylink John": the link to forward.
pub fn paylink_sent(language: &str, customer: &str, owed: &str, url: &str) -> String {
    if is_id(language) {
        format!(
            "Tautan bayar untuk {customer} ({owed}):\n{url}\n\nTeruskan ke dia. Kartu, M-Pesa atau \
             bank lewat Paystack. Begitu dia bayar, saya catat."
        )
    } else if is_sw(language) {
        format!(
            "Kiungo cha malipo cha {customer} ({owed}):\n{url}\n\nMtumie. Kadi, M-Pesa au benki \
             kupitia Paystack. Akilipa, nitarekodi."
        )
    } else {
        format!(
            "Pay link for {customer} ({owed}):\n{url}\n\nForward it to them. Card, M-Pesa or bank \
             through Paystack. When they pay, I'll record it."
        )
    }
}

/// "/paylink" when Friday couldn't make one; `why` is Friday's reason.
pub fn paylink_failed(language: &str, why: &str) -> String {
    if is_id(language) {
        format!("Tidak bisa membuat tautan bayar: {why}")
    } else if is_sw(language) {
        format!("Sikuweza kutengeneza kiungo cha malipo: {why}")
    } else {
        format!("Couldn't make a pay link: {why}")
    }
}

pub fn help(language: &str) -> String {
    if is_id(language) {
        "Cukup ceritakan apa yang terjadi, seperti mengirim pesan ke rekan kerja:\n\
         • terjual 3 karung beras @120\n\
         • bayar 500 untuk transport\n\
         • stok masuk 20 soda\n\n\
         Saya akan mengonfirmasi yang saya catat. Salah? Balas \"batal\" atau /undo dalam 5 menit.\n\n\
         /report menampilkan penjualan hari ini (/report minggu, /report bulan, /report bulan lalu, /report 3 bulan).\n\n\
         /history menampilkan catatan terakhir dengan nomornya. Catatan yang salah setelah 5 menit: \
         /void 12 alasannya. Tidak ada yang dihapus; pemilik atau manajer menyetujui.\n\n\
         /paylink Budi memberi tautan Paystack untuk utang Budi, untuk diteruskan. \
         Begitu dia bayar, saya catat."
            .to_string()
    } else if is_sw(language) {
        "Niambie tu kilichotokea, kama unavyomtumia mwenzako ujumbe:\n\
         • nimeuza mchele mifuko 3 kwa 120\n\
         • nimelipa 500 nauli\n\
         • soda 20 zimeingia\n\n\
         Nitathibitisha nilichorekodi. Kosa? Jibu \"hapana\" au /undo ndani ya dakika 5.\n\n\
         /report inaonyesha mauzo ya leo (/report wiki, /report mwezi, /report mwezi uliopita, /report miezi 3).\n\n\
         /history inaonyesha rekodi za mwisho na nambari zake. Rekodi yenye kosa baada ya dakika 5: \
         /void 12 sababu. Hakuna kinachofutwa kabisa; mwenye duka au meneja anaidhinisha.\n\n\
         /paylink Juma inakupa kiungo cha Paystack cha deni la Juma, umtumie. \
         Akilipa, nitarekodi."
            .to_string()
    } else {
        "Just tell me what happened, the way you'd text a colleague:\n\
         • sold 3 bags of rice at 120\n\
         • paid 500 for transport\n\
         • restocked 20 sodas\n\n\
         I'll confirm what I recorded. A mistake? Reply \"no\" or /undo within 5 minutes.\n\n\
         /report shows today's sales (/report week, /report month, /report last month, /report 3 months).\n\n\
         /history lists the latest entries with their numbers. A wrong entry after 5 minutes: \
         /void 12 the reason. Nothing is deleted; the owner or a manager approves.\n\n\
         /paylink John gives a Paystack link for what John owes, to forward to him. \
         When he pays, I record it."
            .to_string()
    }
}

pub fn private_bot(language: &str, business: &str, user_id: i64) -> String {
    if is_id(language) {
        format!(
            "Halo! Ini asisten toko pribadi {business}, jadi hanya timnya yang bisa memakainya.\n\n\
             ID Telegram Anda: {user_id}\n\
             Jika Anda bekerja di sini, kirim ID ini ke pemilik agar Anda ditambahkan."
        )
    } else if is_sw(language) {
        format!(
            "Habari! Huyu ni msaidizi binafsi wa duka la {business}, kwa hiyo ni timu yake tu inayoweza kumtumia.\n\n\
             Kitambulisho chako cha Telegram: {user_id}\n\
             Kama unafanya kazi hapa, mtumie mwenye duka kitambulisho hiki akuongeze."
        )
    } else {
        format!(
            "Hi! This is {business}'s private shop assistant, so only its team can use it.\n\n\
             Your Telegram ID: {user_id}\n\
             If you work here, send this ID to the owner so they can add you."
        )
    }
}

pub fn your_id(language: &str, user_id: i64) -> String {
    if is_id(language) {
        format!("ID Telegram Anda: {user_id}")
    } else if is_sw(language) {
        format!("Kitambulisho chako cha Telegram: {user_id}")
    } else {
        format!("Your Telegram ID: {user_id}")
    }
}

/// The shared bot, to someone who isn't linked to a business yet.
pub fn shared_link_first(language: &str) -> String {
    if is_id(language) {
        "Halo! Saya Guss, asisten toko di Friday. Untuk memakai saya, buka Friday, pilih Guss, lalu tekan Link my Telegram (di komputer, pindai kode QR dengan ponsel Anda).".to_string()
    } else if is_sw(language) {
        "Habari! Mimi ni Guss, msaidizi wa duka kwenye Friday. Ili kunitumia, fungua Friday, nenda Guss, kisha bonyeza Link my Telegram (kwenye kompyuta, piga picha msimbo wa QR kwa simu yako).".to_string()
    } else {
        "Hi! I'm Guss, the shop assistant in Friday. To use me, open Friday, go to Guss and press Link my Telegram (on a computer, scan the QR code with your phone).".to_string()
    }
}

/// /switch for someone in one business only.
pub fn switch_one(language: &str, name: &str) -> String {
    if is_id(language) {
        format!(
            "Anda hanya bekerja di {name}. Tautkan Telegram Anda dari Friday bisnis lain untuk berpindah di sini."
        )
    } else if is_sw(language) {
        format!(
            "Unafanya kazi katika {name} pekee. Unganisha Telegram yako kutoka Friday ya biashara nyingine ili kubadili hapa."
        )
    } else {
        format!(
            "You work in {name} only. Link your Telegram from another business's Friday to switch here."
        )
    }
}

/// /switch with a choice to make: the buttons follow.
pub fn switch_pick(language: &str, current: &str) -> String {
    if is_id(language) {
        format!("Sekarang Anda bekerja di {current}. Pilih bisnis:")
    } else if is_sw(language) {
        format!("Sasa unafanya kazi katika {current}. Chagua biashara:")
    } else {
        format!("You're working in {current} now. Pick a business:")
    }
}

/// After a pick: everything they send goes there.
pub fn switched(language: &str, name: &str) -> String {
    if is_id(language) {
        format!("Sekarang di {name}. Semua yang Anda kirim masuk ke sana. /switch untuk mengganti.")
    } else if is_sw(language) {
        format!("Sasa uko katika {name}. Kila unachotuma kinaenda huko. /switch kubadili.")
    } else {
        format!("Now in {name}. Everything you send goes there. /switch to change.")
    }
}

/// A pick for a business they aren't linked to (or without shared Guss).
pub fn switch_refused(language: &str) -> String {
    if is_id(language) {
        "Anda tidak tertaut ke bisnis itu. Ketik /switch untuk melihat bisnis Anda.".to_string()
    } else if is_sw(language) {
        "Hujaunganishwa na biashara hiyo. Andika /switch kuona biashara zako.".to_string()
    } else {
        "You aren't linked to that business. Send /switch to see yours.".to_string()
    }
}

/// After linking, for someone now in several businesses.
pub fn switch_hint(language: &str, n: usize) -> String {
    if is_id(language) {
        format!("Anda tertaut ke {n} bisnis. /switch untuk memilih yang sedang Anda kerjakan.")
    } else if is_sw(language) {
        format!("Umeunganishwa na biashara {n}. /switch kuchagua unayofanyia kazi.")
    } else {
        format!("You're linked to {n} businesses. /switch picks the one you're working in.")
    }
}

/// The business is paused (its Friday Host trial or renewal is unpaid):
/// Guss does nothing for it until it's paid.
pub fn business_paused(language: &str) -> String {
    if is_id(language) {
        "Bisnis ini sedang dijeda sampai dibayar di Friday Host. Tidak ada yang dicatat. Pemilik bisa membayar di fridayhost.dev; jika Anda bekerja di bisnis lain, ketik /switch.".to_string()
    } else if is_sw(language) {
        "Biashara hii imesimamishwa hadi ilipiwe kwenye Friday Host. Hakuna kilichorekodiwa. Mmiliki anaweza kulipa kwenye fridayhost.dev; ukifanya kazi katika biashara nyingine, andika /switch.".to_string()
    } else {
        "This business is paused until it's paid in Friday Host, so nothing was recorded. The owner can pay at fridayhost.dev; if you work in another business, send /switch.".to_string()
    }
}

/// The shared bot couldn't ask Friday who someone is.
pub fn friday_unreachable(language: &str) -> String {
    if is_id(language) {
        "Saya tidak bisa menghubungi Friday sekarang. Coba lagi sebentar lagi; tidak ada yang tersimpan.".to_string()
    } else if is_sw(language) {
        "Siwezi kufikia Friday sasa hivi. Jaribu tena baada ya muda mfupi; hakuna kilichohifadhiwa."
            .to_string()
    } else {
        "I can't reach Friday right now. Try again in a minute; nothing was saved.".to_string()
    }
}

pub fn private_chats_only(language: &str) -> String {
    if is_id(language) {
        "Saya hanya bekerja di chat pribadi. Kirim pesan langsung ke saya.".to_string()
    } else if is_sw(language) {
        "Nafanya kazi kwenye mazungumzo ya faragha tu. Nitumie ujumbe moja kwa moja.".to_string()
    } else {
        "I only work in a private chat. Message me directly.".to_string()
    }
}

pub fn unknown_command(language: &str) -> String {
    if is_id(language) {
        "Perintah itu tidak saya kenal. Coba /help.".to_string()
    } else if is_sw(language) {
        "Sijui amri hiyo. Jaribu /help.".to_string()
    } else {
        "I don't know that command. Try /help.".to_string()
    }
}

pub fn bad_report_window(language: &str) -> String {
    if is_id(language) {
        "Pakai /report, /report minggu, /report bulan, /report bulan lalu atau /report 3 bulan."
            .to_string()
    } else if is_sw(language) {
        "Tumia /report, /report wiki, /report mwezi, /report mwezi uliopita au /report miezi 3."
            .to_string()
    } else {
        "Use /report, /report week, /report month, /report last month or /report 3 months."
            .to_string()
    }
}

fn description(language: &str, business: &str) -> String {
    if is_id(language) {
        format!(
            "Asisten toko {business}. Ceritakan apa yang terjadi dengan kata-kata biasa, \
             misalnya \"terjual 3 karung beras @120\" atau \"bayar 500 untuk transport\", \
             dan saya mencatat pembukuannya. Minta /report kapan saja. Hanya tim toko yang bisa memakai saya."
        )
    } else if is_sw(language) {
        format!(
            "Msaidizi wa duka la {business}. Niambie kilichotokea kwa maneno ya kawaida, \
             kama \"nimeuza mchele mifuko 3 kwa 120\" au \"nimelipa 500 nauli\", \
             nami ninatunza vitabu. Omba /report wakati wowote. Ni timu ya duka tu inayoweza kunitumia."
        )
    } else {
        format!(
            "{business}'s shop assistant. Tell me what happened in plain words, like \
             \"sold 3 bags of rice at 120\" or \"paid 500 for transport\", and I keep the books. \
             Ask for /report any time. Only the shop's team can use me."
        )
    }
}

fn short_description(language: &str, business: &str) -> String {
    let s = if is_id(language) {
        format!("Asisten toko {business}: catat penjualan, stok, dan pengeluaran lewat chat.")
    } else if is_sw(language) {
        format!("Msaidizi wa duka la {business}: rekodi mauzo, stoki na matumizi kwa ujumbe.")
    } else {
        format!("{business}'s shop assistant: record sales, stock and expenses by chat.")
    };
    s.chars().take(120).collect()
}

/// The menu for staff: no approvals (plan 12.7, menus by role).
fn staff_commands(language: &str) -> Vec<BotCommand> {
    commands(language)
        .into_iter()
        .filter(|c| c.command != "pending")
        .collect()
}

/// The menu for owners and managers: everything, plus /retry.
fn manager_commands(language: &str) -> Vec<BotCommand> {
    let mut cmds = commands(language);
    let text = if is_id(language) {
        "Kirim ulang catatan ke Friday: /retry 12"
    } else if is_sw(language) {
        "Tuma rekodi tena kwa Friday: /retry 12"
    } else {
        "Send an entry to Friday again: /retry 12"
    };
    cmds.push(BotCommand::new("retry", text));
    cmds
}

/// Gives an owner's or manager's own chat their fuller menu. Logged, never
/// fatal: commands are checked by role whatever the menu shows.
/// Owners and managers get everything; team leaders the approvals too
/// (/pending), without the Friday tools.
pub async fn apply_manager_menu(bot: &Bot, chat_id: ChatId, language: &str, role: Role) {
    let cmds = if role >= Role::Manager {
        manager_commands(language)
    } else {
        commands(language)
    };
    let res = bot
        .set_my_commands(cmds)
        .scope(teloxide::types::BotCommandScope::Chat {
            chat_id: teloxide::types::Recipient::Id(chat_id),
        })
        .await;
    if let Err(e) = res {
        tracing::warn!(error = %e, "couldn't set a manager's command menu");
    }
}

fn commands(language: &str) -> Vec<BotCommand> {
    let sw_of = |cmd: &str| match cmd {
        "report" => "Ripoti ya mauzo: leo, wiki au mwezi",
        "undo" => "Tendua rekodi ya mwisho",
        "history" => "Rekodi za mwisho na nambari zake",
        "void" => "Futa rekodi: /void 12 sababu",
        "pending" => "Maombi ya kufuta ya kuidhinisha",
        "paylink" => "Kiungo cha malipo: /paylink Juma",
        "help" => "Jinsi ya kunitumia",
        "scan" => "Skani barcode au QR",
        _ => "Onyesha kitambulisho chako cha Telegram",
    };
    let c = |cmd: &str, en: &str, id: &str| {
        let text = if is_id(language) {
            id
        } else if is_sw(language) {
            sw_of(cmd)
        } else {
            en
        };
        BotCommand::new(cmd, text)
    };
    vec![
        c(
            "scan",
            "Scan a barcode or QR code",
            "Pindai barcode atau QR",
        ),
        c(
            "report",
            "Sales report: today, week or month",
            "Laporan penjualan: hari ini, minggu, bulan",
        ),
        c(
            "undo",
            "Take back the last entry",
            "Batalkan catatan terakhir",
        ),
        c(
            "history",
            "Latest entries with their numbers",
            "Catatan terakhir dengan nomornya",
        ),
        c(
            "void",
            "Stop an entry counting: /void 12 reason",
            "Batalkan catatan: /void 12 alasan",
        ),
        c(
            "pending",
            "Void requests to approve",
            "Permintaan pembatalan untuk disetujui",
        ),
        c(
            "paylink",
            "A pay link for what a customer owes: /paylink John",
            "Tautan bayar untuk utang pelanggan: /paylink Budi",
        ),
        c("help", "How to use me", "Cara memakai saya"),
        c(
            "myid",
            "Show your Telegram ID",
            "Tampilkan ID Telegram Anda",
        ),
    ]
}

/// Sets the bot's description, short description and command menu, in
/// both languages (Telegram picks by the user's app language), with the
/// business's own language as the default for everyone else. Failures
/// are logged, never fatal: the bot works without its profile.
pub async fn apply_profile(bot: &Bot, business: &str, business_language: &str) {
    let mut ok = true;
    for (lang, code) in [
        (business_language, ""),
        ("en", "en"),
        ("id", "id"),
        ("sw", "sw"),
    ] {
        let mut desc = bot
            .set_my_description()
            .description(description(lang, business));
        let mut short = bot
            .set_my_short_description()
            .short_description(short_description(lang, business));
        // Everyone's menu is the staff one; owners and managers get theirs
        // per chat (apply_manager_menu).
        let mut cmds = bot.set_my_commands(staff_commands(lang));
        if !code.is_empty() {
            desc = desc.language_code(code);
            short = short.language_code(code);
            cmds = cmds.language_code(code);
        }
        for result in [desc.await.err(), short.await.err(), cmds.await.err()]
            .into_iter()
            .flatten()
        {
            ok = false;
            tracing::warn!(error = %result, language = lang, "couldn't set the Telegram bot profile");
        }
    }
    if ok {
        tracing::info!("Telegram bot profile set (description, about text, command menu)");
    }
}

/// What a person's message-box buttons offer: the business's Friday apps
/// (GET /orgs/me/permissions `apps`) and whether they see the money report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Packs {
    pub fleets: bool,
    pub inventory: bool,
    pub hospitality: bool,
    pub properties: bool,
    /// Owners and managers: "How are we doing".
    pub money: bool,
    /// The scan page's buttons this person may use (Friday's access rules):
    /// Sell (pos.sell), Stock in (stock.write), Parcels (Fleets on and
    /// deliveries.write: drivers and warehouse staff).
    pub sell: bool,
    pub stock_in: bool,
    pub parcels: bool,
}

impl Packs {
    pub fn from_apps(apps: &serde_json::Value, money: bool) -> Self {
        Self::from_permissions(&serde_json::json!({ "apps": apps }), money)
    }

    /// From Friday's GET /orgs/me/permissions: the business's apps and this
    /// person's rules. A Friday too old to send rules: apps alone decide.
    pub fn from_permissions(me: &serde_json::Value, money: bool) -> Self {
        let apps = &me["apps"];
        let on = |a: &str| apps.as_array().is_some_and(|l| l.iter().any(|x| x == a));
        let rules = me["rules"].as_object();
        let may = |rule: &str| {
            rules.is_none_or(|r| {
                r.get(rule)
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| !s.is_empty())
            })
        };
        Self {
            fleets: on("fleets"),
            inventory: on("inventory"),
            hospitality: on("hospitality"),
            properties: on("properties"),
            money,
            sell: may("pos.sell"),
            stock_in: may("stock.write"),
            parcels: on("fleets") && may("deliveries.write"),
        }
    }

    /// Guss on its own (no Friday): its own sales and stock, no parcels.
    pub fn standalone(money: bool) -> Self {
        Self {
            money,
            sell: true,
            stock_in: true,
            ..Self::default()
        }
    }
}

/// One-tap questions per pack: (en, id, sw). Each sends its own label as
/// the message, and the pack's parser takes it (tests below hold that).
pub const SOLD_OUT: [&str; 3] = ["🍽 Sold out", "🍽 Habis", "🍽 Imeisha"];
pub const PORTIONS: [&str; 3] = ["🍲 Portions left", "🍲 Sisa porsi", "🍲 Sahani zilizobaki"];
pub const RENT_OWED: [&str; 3] = [
    "🏠 Rent owed",
    "🏠 Sewa belum dibayar",
    "🏠 Kodi inayodaiwa",
];
pub const EMPTY_UNITS: [&str; 3] = ["🔑 Empty units", "🔑 Unit kosong", "🔑 Nyumba zilizo wazi"];
pub const WHAT_TO_BUY: [&str; 3] = ["🧺 What to buy", "🧺 Yang harus dibeli", "🧺 Nini ninunue"];
pub const HOW_ARE_WE: [&str; 3] = [
    "📊 How are we doing",
    "📊 Bagaimana usaha kita",
    "📊 Habari ya biashara",
];

fn label(language: &str, l: [&'static str; 3]) -> &'static str {
    pick_text(language, l[0], l[1], l[2])
}

/// The buttons under the message box for this person's business: the scan
/// page (when set up; Parcels only with Fleets) and one-tap questions for
/// each pack it has. None when there's nothing to offer.
pub fn main_keyboard(
    url: &str,
    language: &str,
    packs: Packs,
) -> Option<teloxide::types::KeyboardMarkup> {
    use teloxide::types::{KeyboardButton, KeyboardMarkup};
    let mut rows: Vec<Vec<KeyboardButton>> = scan_rows(url, language, packs).unwrap_or_default();
    let mut asks: Vec<&str> = Vec::new();
    if packs.hospitality {
        asks.extend([label(language, SOLD_OUT), label(language, PORTIONS)]);
    }
    if packs.properties {
        asks.extend([label(language, RENT_OWED), label(language, EMPTY_UNITS)]);
    }
    if packs.inventory {
        asks.push(label(language, WHAT_TO_BUY));
    }
    if packs.money {
        asks.push(label(language, HOW_ARE_WE));
    }
    rows.extend(
        asks.chunks(2)
            .map(|c| c.iter().map(|l| KeyboardButton::new(*l)).collect()),
    );
    (!rows.is_empty()).then(|| KeyboardMarkup::new(rows).resize_keyboard().persistent())
}

/// The scan page's buttons as rows; Parcels only for a business with Fleets.
fn scan_rows(
    url: &str,
    language: &str,
    packs: Packs,
) -> Option<Vec<Vec<teloxide::types::KeyboardButton>>> {
    use teloxide::types::{ButtonRequest, KeyboardButton, WebAppInfo};
    if url.is_empty() {
        return None;
    }
    let sep = if url.contains('?') { '&' } else { '?' };
    let button = |label: &str, mode: &str| -> Option<KeyboardButton> {
        let url = format!("{url}{sep}mode={mode}").parse().ok()?;
        Some(KeyboardButton::new(label).request(ButtonRequest::WebApp(WebAppInfo { url })))
    };
    let mut first = Vec::new();
    if packs.sell {
        first.push(button(
            pick_text(language, "🛒 Sell", "🛒 Jual", "🛒 Uza"),
            "sell",
        )?);
    }
    if packs.stock_in {
        first.push(button(
            pick_text(
                language,
                "📦 Stock in",
                "📦 Stok masuk",
                "📦 Mzigo umeingia",
            ),
            "stock",
        )?);
    }
    let mut second = Vec::new();
    if packs.parcels {
        second.push(button(
            pick_text(language, "🚚 Parcels", "🚚 Paket", "🚚 Vifurushi"),
            "parcel",
        )?);
    }
    second.push(button(
        pick_text(language, "🔎 Check", "🔎 Cek", "🔎 Angalia"),
        "check",
    )?);
    Some(
        [first, second]
            .into_iter()
            .filter(|r| !r.is_empty())
            .collect(),
    )
}

/// After a Sell scan: how the customer pays, as buttons.
pub fn pay_keyboard(language: &str) -> teloxide::types::KeyboardMarkup {
    use crate::basket::labels::{CANCEL, CASH, MPESA, pick};
    use teloxide::types::{KeyboardButton, KeyboardMarkup};
    KeyboardMarkup::new(vec![
        vec![
            KeyboardButton::new(pick(language, CASH)),
            KeyboardButton::new(pick(language, MPESA)),
        ],
        vec![KeyboardButton::new(pick(language, CANCEL))],
    ])
    .resize_keyboard()
    .one_time_keyboard()
}

/// After a Check scan found a product: what to do with it, as buttons.
pub fn check_keyboard(language: &str) -> teloxide::types::KeyboardMarkup {
    use crate::basket::labels::{DONE, GOT_MORE, SELL_ONE, pick};
    use teloxide::types::{KeyboardButton, KeyboardMarkup};
    KeyboardMarkup::new(vec![
        vec![
            KeyboardButton::new(pick(language, SELL_ONE)),
            KeyboardButton::new(pick(language, GOT_MORE)),
        ],
        vec![KeyboardButton::new(pick(language, DONE))],
    ])
    .resize_keyboard()
    .one_time_keyboard()
}

fn pick_text<'a>(language: &str, en: &'a str, id: &'a str, sw: &'a str) -> &'a str {
    if is_id(language) {
        id
    } else if is_sw(language) {
        sw
    } else {
        en
    }
}

pub fn scan_prompt(language: &str) -> &'static str {
    pick_text(
        language,
        "Scan buttons are below the message box: Sell, Stock in or Check. Scan as many as you need, then tap Send.",
        "Tombol pindai ada di bawah kotak pesan: Jual, Stok masuk, atau Cek. Pindai sebanyak perlu, lalu ketuk Kirim.",
        "Vitufe vya kuskani viko chini ya sanduku la ujumbe: Uza, Mzigo umeingia au Angalia. Skani vingi upendavyo, kisha gusa Tuma.",
    )
}

pub fn scan_not_set_up(language: &str) -> &'static str {
    pick_text(
        language,
        "Scanning isn't set up yet: the owner sets GUSS_CHANNEL__TELEGRAM_SCAN_URL to Friday's /telegram-scan.html.",
        "Pemindaian belum diatur: pemilik mengisi GUSS_CHANNEL__TELEGRAM_SCAN_URL dengan /telegram-scan.html dari Friday.",
        "Kuskani bado hakujawekwa: mwenye duka aweke GUSS_CHANNEL__TELEGRAM_SCAN_URL kwa /telegram-scan.html ya Friday.",
    )
}

pub fn print_usage(language: &str) -> String {
    if is_id(language) {
        "Tulis nomor struk atau catatan: /print A12".into()
    } else if is_sw(language) {
        "Andika namba ya risiti au ujumbe: /print A12".into()
    } else {
        "Say which receipt, or the note to print: /print A12".into()
    }
}

/// The till got the job; it prints or opens within a few seconds if it's open.
pub fn till_job_sent(language: &str, till: &str) -> String {
    if is_id(language) {
        format!("Dikirim ke {till}. Kasir harus terbuka di PC toko.")
    } else if is_sw(language) {
        format!("Imetumwa kwa {till}. Till lazima iwe wazi kwenye kompyuta ya duka.")
    } else {
        format!("Sent to {till}. It happens in a few seconds if the till is open on the shop's PC.")
    }
}

pub fn till_job_failed(language: &str, why: &str) -> String {
    if is_id(language) {
        format!("Tidak bisa: {why}")
    } else if is_sw(language) {
        format!("Imeshindikana: {why}")
    } else {
        format!("Couldn't: {why}")
    }
}

/// "A12" is a receipt number; anything with a space is a note to print.
pub fn print_job(arg: &str) -> serde_json::Value {
    let arg = arg.trim();
    if arg.contains(char::is_whitespace) {
        serde_json::json!({"kind": "print_text", "text": arg})
    } else {
        serde_json::json!({"kind": "print_receipt", "number": arg})
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn switch_takes_an_optional_business_in_three_languages() {
        use super::{Command, parse_command};
        assert_eq!(parse_command("/switch"), Some(Command::Switch(None)));
        assert_eq!(
            parse_command("/badili abc-1"),
            Some(Command::Switch(Some("abc-1".into())))
        );
        assert_eq!(
            parse_command("/ganti@FridayGuss_bot"),
            Some(Command::Switch(None))
        );
    }

    #[test]
    fn the_message_box_follows_the_business_packs() {
        let texts = |k: Option<teloxide::types::KeyboardMarkup>| -> Vec<String> {
            k.map(|k| k.keyboard.into_iter().flatten().map(|b| b.text).collect())
                .unwrap_or_default()
        };
        let url = "https://friday.example/telegram-scan.html";
        let shop = Packs {
            inventory: true,
            ..Packs::standalone(false)
        };
        assert_eq!(
            texts(main_keyboard(url, "en", shop)),
            ["🛒 Sell", "📦 Stock in", "🔎 Check", "🧺 What to buy"]
        );
        let courier = Packs::from_permissions(
            &serde_json::json!({"apps": ["fleets"], "rules": {"deliveries.write": "all", "pos.sell": "all"}}),
            false,
        );
        assert!(texts(main_keyboard(url, "en", courier)).contains(&"🚚 Parcels".to_string()));
        assert!(
            !texts(main_keyboard(url, "en", shop)).contains(&"🚚 Parcels".to_string()),
            "no Fleets, no Parcels"
        );
        let landlord = Packs {
            properties: true,
            money: true,
            ..Packs::default()
        };
        assert_eq!(
            texts(main_keyboard("", "sw", landlord)),
            [
                "🏠 Kodi inayodaiwa",
                "🔑 Nyumba zilizo wazi",
                "📊 Habari ya biashara"
            ]
        );
        assert_eq!(main_keyboard("", "en", Packs::default()), None);
        let apps = serde_json::json!(["invoicing", "hospitality", "inventory"]);
        assert_eq!(
            Packs::from_apps(&apps, false),
            Packs {
                hospitality: true,
                inventory: true,
                ..Packs::standalone(false)
            }
        );
    }

    #[test]
    fn linking_says_what_to_try_first() {
        let shop = Packs {
            money: true,
            ..Packs::standalone(true)
        };
        assert_eq!(
            linked_ok("en", "Baraka", shop),
            "Linked to Baraka! Try sending:
• sold 2 bread at 60
• bought 10 sugar at 150
• how are we doing?
Or tap a button below. /help shows everything."
        );
        let landlord = Packs {
            properties: true,
            money: true,
            ..Packs::default()
        };
        assert!(linked_ok("sw", "Palm", landlord).contains(
            "• nani hajalipa kodi
• habari ya biashara"
        ));
        // Never more than three.
        let all = Packs {
            hospitality: true,
            properties: true,
            ..shop
        };
        assert_eq!(linked_ok("en", "X", all).matches("• ").count(), 3);
    }

    #[test]
    fn scan_buttons_follow_the_persons_job() {
        let texts = |k: Option<teloxide::types::KeyboardMarkup>| -> Vec<String> {
            k.map(|k| k.keyboard.into_iter().flatten().map(|b| b.text).collect())
                .unwrap_or_default()
        };
        let url = "https://friday.example/telegram-scan.html";
        let me = |rules: serde_json::Value| {
            Packs::from_permissions(
                &serde_json::json!({"apps": ["fleets", "inventory"], "rules": rules}),
                false,
            )
        };
        // A warehouse job: stock in and parcels at the store, no selling.
        let warehouse = me(
            serde_json::json!({"stock.write": "loc", "deliveries.write": "loc", "stock.read": "loc"}),
        );
        assert_eq!(
            texts(main_keyboard(url, "en", warehouse)),
            ["📦 Stock in", "🚚 Parcels", "🔎 Check", "🧺 What to buy"]
        );
        // A cashier: sells, no stock in, no parcels.
        let cashier = me(serde_json::json!({"pos.sell": "loc", "stock.read": "loc"}));
        assert_eq!(
            texts(main_keyboard(url, "en", cashier)),
            ["🛒 Sell", "🔎 Check", "🧺 What to buy"]
        );
        // Fleets off: no Parcels, whatever the job.
        let no_fleets = Packs::from_permissions(
            &serde_json::json!({"apps": ["inventory"], "rules": {"deliveries.write": "all"}}),
            false,
        );
        assert!(!no_fleets.parcels);
        // A Friday too old to send rules: the apps decide, as before.
        let old = Packs::from_permissions(&serde_json::json!({"apps": ["fleets"]}), false);
        assert!(old.sell && old.stock_in && old.parcels);
    }

    #[test]
    fn every_button_is_understood_by_its_pack() {
        for i in 0..3 {
            assert_eq!(
                crate::hospitality::parse(SOLD_OUT[i]),
                Some(crate::hospitality::Ask::SoldOut),
                "{}",
                SOLD_OUT[i]
            );
            assert_eq!(
                crate::hospitality::parse(PORTIONS[i]),
                Some(crate::hospitality::Ask::Portions(None)),
                "{}",
                PORTIONS[i]
            );
            assert_eq!(
                crate::properties::parse(RENT_OWED[i]),
                Some(crate::properties::Ask::Unpaid),
                "{}",
                RENT_OWED[i]
            );
            assert_eq!(
                crate::properties::parse(EMPTY_UNITS[i]),
                Some(crate::properties::Ask::Empty),
                "{}",
                EMPTY_UNITS[i]
            );
            assert!(
                crate::restock::is_restock_question(WHAT_TO_BUY[i]),
                "{}",
                WHAT_TO_BUY[i]
            );
            assert!(
                crate::owner_report::asked(HOW_ARE_WE[i]).is_some(),
                "{}",
                HOW_ARE_WE[i]
            );
            // and none of them is ever a write
            for b in [
                SOLD_OUT[i],
                PORTIONS[i],
                RENT_OWED[i],
                EMPTY_UNITS[i],
                WHAT_TO_BUY[i],
                HOW_ARE_WE[i],
            ] {
                assert_eq!(crate::pack_writes::parse(b), None, "{b}");
            }
        }
    }

    #[test]
    fn print_and_drawer_reach_the_till() {
        assert_eq!(
            parse_command("/print A12"),
            Some(Command::Print(Some("A12".into())))
        );
        assert_eq!(parse_command("/droo"), Some(Command::Drawer));
        assert_eq!(print_job("A12")["kind"], "print_receipt");
        assert_eq!(print_job("Sugar 2kg for Juma")["kind"], "print_text");
    }
    use super::*;

    #[test]
    fn access_rules() {
        let open = TelegramAccess::default();
        assert!(open.is_open() && open.allows(1));
        let owned = TelegramAccess {
            manager_user_ids: vec![],
            owner_chat_id: Some(10),
            allowed_user_ids: vec![20],
            friday_only: false,
        };
        assert!(owned.allows(10) && owned.allows(20) && !owned.allows(30));
        let (ids, bad) = TelegramAccess::parse_ids(" 20, 30;x  40 ");
        assert_eq!(ids, vec![20, 30, 40]);
        assert_eq!(bad, vec!["x".to_string()]);
    }

    #[test]
    fn roles_follow_the_configured_ids() {
        let access = TelegramAccess {
            owner_chat_id: Some(10),
            manager_user_ids: vec![15],
            allowed_user_ids: vec![20],
            friday_only: false,
        };
        assert_eq!(access.role_of(10), Some(Role::Owner));
        assert_eq!(access.role_of(15), Some(Role::Manager));
        assert_eq!(access.role_of(20), Some(Role::Staff));
        assert_eq!(access.role_of(30), None);
        assert_eq!(access.approver_chats(), vec![10, 15]);
        assert_eq!(TelegramAccess::default().role_of(99), Some(Role::Owner));
    }

    #[test]
    fn journal_commands_parse() {
        assert_eq!(
            parse_command("/void 12 Recorded Twice"),
            Some(Command::Void(Some("12 Recorded Twice".into())))
        );
        assert_eq!(parse_command("/history"), Some(Command::History));
        assert_eq!(
            parse_command("/setujui 3"),
            Some(Command::Approve(Some("3".into())))
        );
        assert_eq!(
            number_and_rest(Some("#12 recorded twice")),
            Some((12, "recorded twice".into()))
        );
        assert_eq!(number_and_rest(Some("12")), Some((12, String::new())));
        assert_eq!(number_and_rest(Some("twelve")), None);
        assert_eq!(number_and_rest(None), None);
    }

    #[test]
    fn commands_parse() {
        assert_eq!(parse_command("/start"), Some(Command::Start));
        assert_eq!(
            parse_command("/start link-AbC_9"),
            Some(Command::StartLink("AbC_9".into()))
        );
        assert_eq!(parse_command("/start link-"), Some(Command::Start));
        assert_eq!(
            parse_command("/report@shop_bot week"),
            Some(Command::Report(Some("week".into())))
        );
        assert_eq!(parse_command("/laporan"), Some(Command::Report(None)));
        assert_eq!(parse_command("/batal"), Some(Command::Undo));
        assert_eq!(parse_command("/whatever"), Some(Command::Unknown));
        assert_eq!(parse_command("sold 3 rice"), None);
        assert!(report_window(Some("bulan")).is_some());
        assert!(report_window(Some("year")).is_none());
    }

    #[test]
    fn texts_are_bilingual_and_fit_limits() {
        for lang in ["en", "id", "sw"] {
            assert!(description(lang, "Demo Shop").chars().count() <= 512);
            assert!(short_description(lang, &"x".repeat(200)).chars().count() <= 120);
            assert!(welcome(lang, "Demo Shop", "Ann").contains("Demo Shop"));
            assert!(private_bot(lang, "Demo Shop", 42).contains("42"));
        }
        assert_ne!(help("en"), help("id"));
        assert_ne!(help("en"), help("sw"));
        assert!(report_window(Some("wiki")).is_some());
    }
}
