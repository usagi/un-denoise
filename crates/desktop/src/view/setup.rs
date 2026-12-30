use super::*;
use std::{os::windows::process::CommandExt, process::Command};
use unuit_ui::{Clipboard, SystemClipboard};
type Roles = Vec<Option<(String, String)>>;
#[derive(Default)]
pub(super) struct Setup {
    pub(super) from_outputs: bool,
    pub(super) busy: bool,
    pub(super) restart: bool,
    pub(super) message: Option<String>,
    before: Roles,
    now: Roles,
    tab: usize,
    role: usize,
}
impl Setup {
    pub(super) fn load(path: &Path) -> Self {
        let before: Roles = fs::read(path.with_extension("cable.json"))
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or_default();
        let now = if before.len() == 6 {
            undenoise_service::default_roles().unwrap_or_default()
        } else {
            vec![]
        };
        Self {
            before,
            now,
            ..Self::default()
        }
    }
    fn differences(&self) -> Vec<usize> {
        (0..6)
            .filter(|&i| match (self.before.get(i), self.now.get(i)) {
                (Some(a), Some(b)) => a.as_ref().map(|x| &x.0) != b.as_ref().map(|x| &x.0),
                _ => false,
            })
            .collect()
    }
}
fn system_program(name: &str) -> Command {
    let mut c = Command::new(
        PathBuf::from(std::env::var_os("SystemRoot").expect("Windows system root"))
            .join("System32")
            .join(name),
    );
    c.creation_flags(0x08000000);
    c
}
fn install() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let code = system_program(r"WindowsPowerShell\v1.0\powershell.exe")
        .current_dir(dir.path())
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("cable.ps1"),
        ])
        .output()
        .map_err(|e| e.to_string())?
        .status
        .code();
    if code == Some(0) {
        return Ok(());
    }
    Err(match code {
        Some(21) => tr(
            "導入済みです。無効な機器をご確認ください。",
            "Already installed. Check disabled devices.",
        ),
        Some(22 | 23) => tr(
            "ファイルの検証に失敗。導入を中止しました。",
            "Verification failed. Installation cancelled.",
        ),
        Some(24) => tr(
            "管理者の承認が得られないか、起動できませんでした。",
            "Approval declined or setup could not start.",
        ),
        Some(25) => tr(
            "セットアップが正常に完了しませんでした。",
            "Setup did not complete successfully.",
        ),
        _ => tr(
            "機器の確認またはダウンロードに失敗しました。",
            "Could not check devices or download the installer.",
        ),
    }
    .into())
}
fn is_cable(d: &Device) -> bool {
    standard_end(d)
        || d.name
            .to_ascii_lowercase()
            .contains("vb-audio virtual cable")
}
impl View {
    fn pair(&self) -> Option<(&Device, &Device)> {
        let ds = self.devices.as_ref()?;
        let one = |input| {
            let mut it = ds.iter().filter(|d| {
                d.input == input
                    && standard_end(d)
                    && d.name
                        .to_ascii_lowercase()
                        .contains("vb-audio virtual cable")
            });
            let d = it.next()?;
            it.next().is_none().then_some(d)
        };
        Some((one(false)?, one(true)?))
    }
    pub(super) fn read_roles(&mut self) {
        self.setup.now = undenoise_service::default_roles().unwrap_or_default();
        self.setup.role = 0;
    }
    pub(super) fn refresh_setup(&mut self) {
        self.read_roles();
        self.send(Request::Devices);
    }
    pub(super) fn setup_act(&mut self, act: Act) -> Then {
        let journal = self.look_path.with_extension("cable.json");
        match act {
            Act::Route => {
                self.page = Page::Preferences;
                self.setup.from_outputs = false;
                self.refresh_setup();
            }
            Act::Guide(i) => {
                self.page = Page::Cable;
                self.setup.tab = i;
                self.refresh_setup();
            }
            Act::Finish => {
                self.page = Page::Home;
                return Then::Focus(Act::Route);
            }
            Act::SignIn => {
                if let Some(s) = tray::startup()
                    && let Err(e) = s.set(!s.on())
                {
                    self.refused = Some(e.to_string())
                }
            }
            Act::Sound(recording) => {
                if let Err(e) = system_program("control.exe")
                    .arg(if recording {
                        "mmsys.cpl,,1"
                    } else {
                        "mmsys.cpl,,0"
                    })
                    .spawn()
                {
                    self.refused = Some(e.to_string())
                }
            }
            Act::CopyDevice => {
                if let Some((_, d)) = self.pair() {
                    match SystemClipboard::default().write(&d.name) {
                        Ok(()) => self.copied = true,
                        Err(e) => self.refused = Some(e.to_string()),
                    }
                }
            }
            Act::StartCable => {
                if let Some((d, end)) = self.pair()
                    && self.selected_device(true).is_some_and(|m| m.id != end.id)
                {
                    self.wish[1] = Some(d.id.clone());
                    self.page = Page::Outputs;
                    return Then::Focus(Act::Begin);
                }
            }
            Act::InstallCable => {
                if self.setup.busy
                    || self.setup.restart
                    || self
                        .devices
                        .as_ref()
                        .is_none_or(|ds| ds.iter().any(is_cable))
                {
                    return Then::Stay;
                }
                self.read_roles();
                if self.setup.now.len() != 6 {
                    self.refused = Some(
                        tr(
                            "既定の機器を確認できません。",
                            "Cannot check Windows defaults.",
                        )
                        .into(),
                    );
                    return Then::Stay;
                }
                let Some(post) = self.post.clone() else {
                    return Then::Stay;
                };
                if !journal.exists()
                    && let Err(e) =
                        fs::write(&journal, serde_json::to_vec(&self.setup.now).unwrap())
                {
                    self.refused = Some(e.to_string());
                    return Then::Stay;
                }
                self.setup.before = Setup::load(&self.look_path).before;
                self.setup.busy = true;
                self.setup.message = None;
                thread::spawn(move || {
                    post.send(News::Setup(install()));
                });
            }
            Act::RestoreRoles => {
                self.page = Page::Restore;
                self.read_roles();
            }
            Act::RescanRoles => {
                self.refresh_setup();
            }
            Act::MoreRoles => self.setup.role += 1,
            Act::AcceptRoles => {
                if self.setup.busy || self.setup.restart {
                    return Then::Stay;
                }
                if journal.exists()
                    && let Err(e) = fs::remove_file(journal)
                {
                    self.refused = Some(e.to_string());
                    return Then::Stay;
                }
                self.setup.before.clear();
                self.setup.message = None;
                self.page = if self.status.as_ref().is_some_and(|s| s.route.is_some()) {
                    Page::Preferences
                } else {
                    Page::Inputs
                };
                self.refresh_setup();
            }
            _ => {}
        }
        Then::Stay
    }
}

impl View {
    pub(super) fn paint_setup(&self, f: &mut Paper<'_>, b: Bounds, y: f32) {
        let row = |dy, h| b.local(0., y + dy, b.w, h);
        let t = self.tier();
        let btn = |f: &mut Paper<'_>, a, r, l: &str, k| t.button(f, a, r, l, k, true);
        let label =
            |f: &mut Paper<'_>, dy, s: &str| line(f, row(dy, 24.), s, 15., TEXT, Align::Center);
        let startup = |f: &mut Paper<'_>, dy| {
            let s = tray::startup();
            let on = s.is_some_and(|s| s.on());
            t.button(
                f,
                Act::SignIn,
                row(dy, LOW),
                if on {
                    tr("サインイン時に自動起動　オン", "Launch at sign-in · On")
                } else {
                    tr("サインイン時に自動起動　オフ", "Launch at sign-in · Off")
                },
                if on { Face::Selected } else { Face::Plain },
                s.is_some(),
            );
        };
        let back = tr("戻る", "Back");
        let refresh = tr("再確認", "Refresh");
        let rec = tr("Windows の録音設定を開く", "Open recording settings");
        if let Some(e) = &self.refused {
            line(f, row(389., 24.), e, 13., WARN, Align::Start);
        }
        if self.page == Page::Preferences {
            label(f, 0., tr("声の通り道", "Audio routing"));
            btn(
                f,
                Act::Choose,
                row(32., LOW),
                tr("マイクと出力先を変更", "Change microphone and output"),
                Face::Plain,
            );
            btn(
                f,
                Act::Guide(0),
                row(82., LOW),
                tr("Windows・通話アプリの設定", "Windows and app setup"),
                Face::Plain,
            );
            label(f, 144., tr("Windows での起動", "Windows startup"));
            startup(f, 176.);
            prose(
                f,
                row(222., 54.),
                tr(
                    "自動起動時は通常、画面を開かずトレイに常駐します。終了中は加工した声を送れません。",
                    "Starts in the tray when configured. Keep the app running to send processed audio.",
                ),
            );
            if !self.setup.before.is_empty() {
                btn(
                    f,
                    Act::RestoreRoles,
                    row(280., LOW),
                    tr("導入前の既定の機器を確認", "Review previous defaults"),
                    Face::Plain,
                );
            }
            btn(
                f,
                Act::Finish,
                row(340., LOW),
                tr("ホームに戻る", "Home"),
                Face::Gold,
            );
            return;
        }
        if self.page == Page::Restore {
            let d = self.setup.differences();
            prose(f,row(0.,65.),self.setup.message.as_deref().unwrap_or(tr("以前の機器に戻すには、Windows で下記の機器を右クリックし、該当する既定の設定を選びます。","To restore a default, right-click the previous device in Windows and select the corresponding role.")));
            if !d.is_empty() {
                let j = self.setup.role % d.len();
                let i = d[j];
                let role = [
                    tr("既定", "Default"),
                    tr("マルチメディア", "Multimedia"),
                    tr("通信用", "Communications"),
                ][i % 3];
                label(
                    f,
                    68.,
                    &format!(
                        "{} / {}   {} · {}",
                        j + 1,
                        d.len(),
                        if i >= 3 {
                            tr("録音", "Recording")
                        } else {
                            tr("再生", "Playback")
                        },
                        role
                    ),
                );
                for (k, v) in [&self.setup.before, &self.setup.now]
                    .into_iter()
                    .enumerate()
                {
                    let n = v[i].as_ref().map_or("—", |x| x.1.as_str());
                    prose(
                        f,
                        row(98. + k as f32 * 44., 44.),
                        &format!(
                            "{}  {n}",
                            if k == 0 {
                                tr("導入前", "Before")
                            } else {
                                tr("現在", "Now")
                            }
                        ),
                    );
                }
                btn(
                    f,
                    Act::Sound(i >= 3),
                    row(190., LOW),
                    if i >= 3 {
                        rec
                    } else {
                        tr("Windows の再生設定を開く", "Open playback settings")
                    },
                    Face::Gold,
                );
                if d.len() > 1 {
                    btn(
                        f,
                        Act::MoreRoles,
                        row(237., LOW),
                        tr("次の変更を見る", "Next change"),
                        Face::Plain,
                    );
                }
            } else {
                label(
                    f,
                    90.,
                    if self.setup.now.len() == 6 && self.setup.before.len() == 6 {
                        tr("既定の機器に変更はありません", "Defaults unchanged")
                    } else {
                        tr("機器を確認できません", "Defaults unavailable")
                    },
                );
            }
            let [a, c] = parts::parts(row(286., LOW));
            btn(
                f,
                Act::Back,
                a,
                tr("記録を残す", "Keep record"),
                Face::Plain,
            );
            btn(f, Act::RescanRoles, c, refresh, Face::Plain);
            if !self.setup.restart && !self.setup.busy {
                btn(
                    f,
                    Act::AcceptRoles,
                    row(338., LOW),
                    tr("確認完了・記録を消して進む", "Clear record and continue"),
                    Face::Plain,
                );
            }
            return;
        }
        let [a, c] = parts::parts(row(344., LOW));
        btn(
            f,
            Act::Back,
            a,
            if self.setup.from_outputs {
                tr("出力先一覧", "All outputs")
            } else {
                back
            },
            Face::Plain,
        );
        if let Some((_, end)) = self.pair() {
            for (i, (l, r)) in [
                tr("Windows 全体", "Windows"),
                "Discord",
                "OBS",
                "VRChat",
                tr("その他", "Other"),
            ]
            .into_iter()
            .zip(
                parts::parts::<3>(row(0., LOW))
                    .into_iter()
                    .chain(parts::parts::<2>(row(43., LOW))),
            )
            .enumerate()
            {
                btn(
                    f,
                    Act::Guide(i),
                    r,
                    l,
                    if self.setup.tab == i {
                        Face::Selected
                    } else {
                        Face::Plain
                    },
                );
            }
            label(
                f,
                86.,
                tr("マイクに選ぶ機器 · VB-Audio", "Microphone · VB-Audio"),
            );
            line(f, row(111., 26.), "CABLE Output", 20., TEXT, Align::Center);
            let [p, q] = parts::parts(row(143., LOW));
            btn(
                f,
                Act::CopyDevice,
                p,
                if self.copied {
                    tr("コピー済み", "Copied")
                } else {
                    tr("機器名をコピー", "Copy name")
                },
                Face::Plain,
            );
            btn(f, Act::RescanRoles, q, refresh, Face::Plain);
            if self.setup.tab == 0 {
                prose(
                    f,
                    row(185., 42.),
                    tr(
                        "「既定」を使うアプリにまとめて届けます。録音設定で右クリックし、既定と通信用に設定。",
                        "For apps using defaults, right-click CABLE Output in Recording and set both default roles.",
                    ),
                );
                let mark = |i: usize| {
                    if self
                        .setup
                        .now
                        .get(i)
                        .and_then(Option::as_ref)
                        .is_some_and(|e| e.0 == end.id)
                    {
                        "✓"
                    } else {
                        "—"
                    }
                };
                label(
                    f,
                    228.,
                    &format!(
                        "{} {}      {} {}",
                        mark(3),
                        tr("既定", "Default"),
                        mark(5),
                        tr("通信用", "Calls")
                    ),
                );
                btn(f, Act::Sound(true), row(252., LOW), rec, Face::Plain);
                startup(f, 296.);
            } else {
                prose(
                    f,
                    row(190., 130.),
                    match self.setup.tab {
                        1 => tr(
                            "ユーザー設定 → 音声・ビデオ → 入力デバイスで CABLE Output を選び、マイクテストで確認します。",
                            "User Settings → Voice & Video → Input Device. Select CABLE Output and test your microphone.",
                        ),
                        2 => tr(
                            "ソースの ＋ → 音声入力キャプチャ → デバイスで CABLE Output を選択。マイクの二重取り込みに注意してください。",
                            "Sources → + → Audio Input Capture → Device. Choose CABLE Output. Avoid capturing the same microphone twice.",
                        ),
                        3 => tr(
                            "オーディオ設定 → マイクで CABLE Output を選び、声に反応するか確認します。",
                            "Audio settings → Microphone. Select CABLE Output and check the meter.",
                        ),
                        _ => tr(
                            "アプリのマイク入力は CABLE Output。スピーカーやヘッドホンはそのままで使えます。",
                            "Select CABLE Output as the app microphone. Leave your speakers or headphones unchanged.",
                        ),
                    },
                );
            }
            if self.setup.from_outputs {
                t.button(
                    f,
                    Act::StartCable,
                    c,
                    tr("出口を選択", "Use cable"),
                    Face::Gold,
                    self.selected_device(true).is_some_and(|m| m.id != end.id),
                );
            } else {
                btn(f, Act::Finish, c, tr("完了", "Done"), Face::Gold);
            }
        } else {
            btn(f, Act::RescanRoles, c, refresh, Face::Plain);
            label(
                f,
                0.,
                tr(
                    "マイク → U.N. DeNoise → 通話・配信",
                    "Mic → U.N. DeNoise → App",
                ),
            );
            prose(
                f,
                row(38., 65.),
                tr(
                    "加工した声をアプリに届けるには、仮想ケーブルを使います。U.N. DeNoise の出口は CABLE Input、通話アプリのマイクは CABLE Output です。",
                    "Use a virtual cable to send processed audio. DeNoise sends to CABLE Input. Your app listens to CABLE Output.",
                ),
            );
            let found = self
                .devices
                .as_ref()
                .is_some_and(|v| v.iter().any(is_cable));
            prose(
                f,
                row(108., 105.),
                if found {
                    tr(
                        "ケーブルの両端を特定できません。再起動後も続く場合は Windows の録音・再生設定で名前と有効状態を確認してください。",
                        "Cannot identify both ends. After restart, check device names and enabled status in Windows.",
                    )
                } else {
                    tr(
                        "VB-Audio 公式から VB-CABLE（Donationware）を取得して導入します。管理者の承認が必要です。既定のマイクやスピーカーが変わることがあります。導入後はご自身で PC を再起動してください。",
                        "Downloads VB-CABLE (Donationware) from VB-Audio. Requires administrator approval. Your default mic and speakers may change. Restart Windows yourself afterwards.",
                    )
                },
            );
            btn(
                f,
                Act::CableSite,
                row(216., LOW),
                tr(
                    "VB-Audio 公式・寄付のご案内",
                    "VB-Audio website and donations",
                ),
                Face::Plain,
            );
            if found {
                btn(f, Act::Sound(true), row(270., LOW), rec, Face::Plain);
            } else {
                t.button(
                    f,
                    Act::InstallCable,
                    row(270., LOW),
                    if self.setup.busy {
                        tr("取得・導入中…", "Installing…")
                    } else {
                        tr("VB-CABLE を導入", "Install VB-CABLE")
                    },
                    Face::Gold,
                    !self.setup.busy && !self.setup.restart && self.devices.is_some(),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_changes_compare_identity_in_each_role() {
        let mut s = Setup {
            before: vec![Some(("a".into(), "old".into())); 6],
            now: vec![Some(("a".into(), "renamed".into())); 6],
            ..Default::default()
        };
        assert!(s.differences().is_empty());
        s.now[0] = None;
        s.now[4] = Some(("b".into(), "old".into()));
        s.now[5] = None;
        assert_eq!(s.differences(), [0, 4, 5]);
        s.now.clear();
        assert!(s.differences().is_empty());
    }
}
