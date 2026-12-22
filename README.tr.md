<!-- LOGO -->
<h1 align="center">
  <img src="assets/icon.png" alt="Runner" width="128" />
  <br />
  Runner
</h1>

<p align="center">
  <a href="https://github.com/yicheng47/runner/stargazers"><img src="https://img.shields.io/github/stars/yicheng47/runner?style=flat-square&logo=github&label=stars" alt="GitHub stars" /></a>
  <a href="https://github.com/yicheng47/runner/releases"><img src="https://img.shields.io/github/downloads/yicheng47/runner/total?style=flat-square&label=downloads" alt="İndirmeler" /></a>
  <a href="./LICENSE"><img src="https://img.shields.io/github/license/yicheng47/runner?style=flat-square&cacheSeconds=86400" alt="Lisans" /></a>
  <a href="https://discord.gg/6BrfZdHKNf"><img src="https://img.shields.io/badge/Discord-join%20community-5865F2?style=flat-square&logo=discord&logoColor=white" alt="Runner Discord topluluğuna katıl" /></a>
  <a href="#topluluk"><img src="https://img.shields.io/badge/WeChat-user%20group-07C160?style=flat-square&logo=wechat&logoColor=white" alt="WeChat kullanıcı grubu" /></a>
  <a href="https://runnersh.dev/downloads/"><img src="https://img.shields.io/badge/macOS%20%7C%20Windows%20%7C%20Linux%20%28beta%29-2ea44f?style=flat-square" alt="macOS, Windows ve Linux (beta)" /></a>
  <a href="https://ko-fi.com/yichengwang"><img src="https://img.shields.io/badge/Sponsor-Ko--fi-FF5E5B?style=flat-square" alt="Ko-fi üzerinden Runner'a sponsor ol" /></a>
</p>

<p align="center">
  <a href="./README.md">English</a> · <a href="./README.zh-CN.md">简体中文</a> · Türkçe
</p>

<p align="center">
  <strong>Terminal ajanlarının birlikte çalıştığı yer.</strong>
  <br />
  Runner, kodlama ajanları için modern bir terminal çoklayıcısıdır.
</p>

<p align="center">
  <a href="https://runnersh.dev/downloads/"><strong>Runner’ı indirin</strong></a>
  ·
  <a href="https://runnersh.dev/">Web sitesi</a>
  ·
  <a href="./docs/guide/README.md">Kullanım kılavuzu</a>
</p>

<p align="center">
  <img src="assets/hero.png" alt="Masaüstünde Claude Code terminali beş testin de geçtiğini gösteriyor. Antigravity CLI kodu inceliyor, Codex test sonuçlarını doğruluyor. Bir iPhone ekranında proje listesi, bir Android telefon ekranında ise görev akışı ve ekibin sorusu yer alıyor." width="100%" />
</p>

<p align="center">
  <a href="#hızlı-başlangıç">Hızlı başlangıç</a>
  ·
  <a href="#demo">Demo</a>
  ·
  <a href="#mobil">Mobil</a>
  ·
  <a href="#özellikler">Özellikler</a>
  ·
  <a href="#runner-cli">CLI</a>
  ·
  <a href="#desteklenen-ajanlar">Ajanlar</a>
  ·
  <a href="#örnek-ekip">Örnek ekip</a>
  ·
  <a href="#topluluk">Topluluk</a>
  ·
  <a href="./CONTRIBUTING.md">Katkıda bulunma</a>
</p>

## Hızlı başlangıç

1. macOS (Apple Silicon veya Intel), Windows (x64) ya da Linux (beta, ARM64 veya x86_64) için **[Runner’ı indirin](https://runnersh.dev/downloads/)**.
2. **Bir ajan ayarlayın.** Runner ilk açılışta yüklü komut satırı araçlarını algılar. Gerekirse [bir ajan yükleyin veya oturum açın](./docs/guide/getting-started/install.md#set-up-an-agent).
3. **[Start your first chat](./docs/guide/getting-started/first-chat.md) düğmesine tıklayın.** Ajanı seçmeden önce klasörü kontrol edin ve örnek istemi düzenleyin veya silin. Runner sohbet başlarken istemi otomatik olarak gönderir.

Bir ekiple başlamak için kurulum sırasında başlangıç ekibi seçeneğini açık bırakın. Başlatıcıda **Mission → Pair coding** seçeneğini belirleyin ve [ekibe bir hedef verin](./docs/guide/getting-started/first-mission.md).

## Demo

Bir ekibin gerçek terminallerde nasıl çalıştığını ve size nasıl soru sorduğunu izleyin. Ardından değişiklikleri inceleyin ve çalışmayı telefonunuzdan takip edin.

https://github.com/user-attachments/assets/13e4d920-a803-47d5-8a99-8078b364bc3e

## Mobil

Telefonunuzdan eşleştirdiğiniz Mac, Windows veya Linux bilgisayarındaki canlı terminalleri izleyin, sohbet ve görev başlatın ve ekibinize yanıt verin. Her iki mobil uygulama da açık kaynaklıdır.

| Platform | Aşama | Kurulum | Kaynak kodu |
| --- | --- | --- | --- |
| iOS | Herkese açık beta | [TestFlight üzerinden katılın](https://testflight.apple.com/join/CRdfZzmS) | [runner-ios](https://github.com/yicheng47/runner-ios) |
| Android | Alfa | [APK dosyasını indirin](https://github.com/yicheng47/runner-android/releases/latest) | [runner-android](https://github.com/yicheng47/runner-android) |

Tek kullanımlık QR kodu veya bağlantıyla [yerel ağınız ya da Tailscale üzerinden eşleştirin](./docs/guide/guides/remote-access.md). Doğrudan bağlantı için Runner hesabı veya davetiye gerekmez.

> **İsteğe bağlı aktarım hizmeti.** Runner’ın aktarım sunucusu bulut üzerinden cihaz keşfi, doğrudan bağlantı kurulamadığında yedek bağlantı ve iPhone’a anlık bildirim sağlar. Hizmet şu anda yalnızca Çin anakarasında davetle erişilen özel beta aşamasındadır. [Bekleme listesine katılın →](https://runnersh.dev/beta/)

<p align="center">
  <img src="assets/ios-showcase-0.22.0.png" alt="iOS için Runner’da bağlantı haritası, etkin oturumlar, ekipten gelen bir soru ve canlı terminal" width="100%" />
</p>

## Özellikler

Yerel masaüstü uygulaması Rust, GPUI ve libghostty-vt ile geliştirildi. Oturum geçmişiniz bilgisayarınızda kalır.

### Ekiple çalışma

- **Yeniden kullanılabilir ekipler.** Her rol için istem, ajan ve model seçiminizi kaydedin, ardından ortak talimatlarla [bir ekip oluşturun](./docs/guide/guides/build-a-crew.md).
- **Görevler.** Ekibe tek bir hedef verin. Ajanlar [ortak akışta](./assets/mission_feed.png) işi birbirine devreder ve size soru sorar. Çalıştırılan komutları ve çıktılarını görmek için [bir ajanın terminalini](./assets/mission_terminal.png) açın.
- **Bağlı sohbetler.** Bir sohbetten görev başlattığınızda ekip size ihtiyaç duyarsa, görev başarısız olursa veya tüm ajanlar beklemeye geçerse Runner [aynı sohbete haber verir](./docs/guide/concepts/missions.md#linked-chat-and-reports).

### Terminaller ve kod inceleme

- **Yerel terminaller.** Her ajan kendi komut satırı arayüzünü ve kısayollarını kullanır. Ajanlarla kabuğu yan yana çalıştırmak için [sekmeyi bölün](./assets/chat_split.png).
- **Projeler.** Sohbetleri ve görevleri klasöre göre gruplandırın, bölmeleri yeniden düzenleyin ve yeni pencereler açın. Açık ve koyu temalar hem uygulamaya hem de terminallere uygulanır.
- **Dosyalar ve değişiklikler.** Ajanın terminalinin yanında [dosyalara göz atın](./docs/guide/guides/chats-and-windows.md#browse-files-in-the-right-sidebar), Markdown önizlemesini açın ve [Git değişikliklerini inceleyin](./docs/guide/guides/chats-and-windows.md#review-changes-in-the-right-sidebar). [Örnek fark görünümü →](./assets/changes-diff-0.21.3.png)

### Arka planda çalışma ve uzaktan erişim

- **Arka plan oturumları.** Çıkarken **Keep running** seçeneğini belirleyin. Arka plan hizmeti (`runnerd`) terminalleri açık tutar, böylece daha sonra yeniden bağlanabilirsiniz.
- **Bildirimler.** İlgili sohbeti veya görevi açmak için masaüstü bildirimine tıklayın.
- **Uzaktan erişim.** Kenar çubuğundan başka bir bilgisayara geçin veya [telefonunuzdan bağlanın](#mobil). Oturumlar uçtan uca şifrelenir.

### Araçlar ve otomasyon

- <a id="runner-cli"></a>**[Runner CLI](./docs/guide/guides/drive-runner-from-agents.md).** Masaüstü uygulaması kapalıyken bile ajanlar ve betikler `runner` komutuyla sohbet başlatabilir, ekip çalıştırabilir ve görevleri takip edebilir. Yapılandırılmış çıktı için `--json` kullanın.
- **MCP ve beceriler.** Ayarlardan her ajan için [MCP sunucularını ve becerileri yönetin](./docs/guide/guides/mcp-and-skills.md).

## Desteklenen ajanlar

| Destek düzeyi | Ajanlar | Kapsam |
| --- | --- | --- |
| Birinci düzey | Claude Code, Codex, Antigravity CLI, pi | Runner ekibi bu entegrasyonları test eder ve CLI değişikliklerini takip eder. |
| Topluluk | Grok Build, GitHub Copilot CLI, Cursor, OpenCode v2, TRAE CLI (isteğe bağlı) | Bakım büyük ölçüde topluluğun bildirimlerine ve katkılarına dayanır. |
| Temel | oh-my-pi | Genel bağdaştırıcı üzerinden sohbet ve görev desteği sunulur. Ek özellikler sınırlıdır. |

[Ajanların özelliklerini ve platform desteğini karşılaştırın →](./docs/guide/reference/supported-agents.md)

## Örnek ekip

Kurulum sırasında Runner size **Pair coding** ekibini oluşturmayı önerir. Mümkünse iki farklı ajan seçer. Yalnızca bir uygun ajan varsa onu iki ayrı terminalde farklı rollerle çalıştırır.

- **`@coder`** değişikliği yapar ve incelemesi için `@reviewer` rolündeki ajana gönderir.
- **`@reviewer`** değişiklikleri inceler ve bulduğu sorunları bildirir. Sorun kalmayana kadar bu adımlar tekrarlanır.

Ajanların dosyaları düzenleyip komut çalıştırabileceği bir test deposunda şu hedefi deneyin.

> README.md dosyasındaki bozuk bağlantıları düzeltin. İncelemeyi yapan ajan her bağlantının hedefini doğrulasın. Değişiklikleri inceleyebilmem için commit oluşturmayın.

Yazılım geliştirme, yazı ve video üretimi için [örnek ekiplere göz atın](./examples/). `.crew.toml` dosyasını **Crews → + → Import template…** ile içe aktarın veya önizleme için `runner crew import <file> --dry-run` komutunu çalıştırın. [Ekipleri ve rolleri içe aktarma →](./docs/guide/guides/build-a-crew.md#share-or-import-a-template)

## Topluluk

- Sorular, iş akışları, hata bildirimleri ve katkı tartışmaları için [Runner Discord](https://discord.gg/6BrfZdHKNf) sunucusuna katılın.
- Hatalar ve özellik istekleri: [GitHub Issues](https://github.com/yicheng47/runner/issues).
- Açık kaynaklı projeleri tartışmak ve paylaşmak için bir topluluk sağladığı için [LINUX DO](https://linux.do) topluluğuna teşekkürler.
- Kurulum yardımı, iş akışları ve geri bildirim için Runner WeChat grubuna katılmak üzere aşağıdaki QR kodunu tarayın. Kod 2026-12-22 tarihinde güncellendi ve 7 gün geçerlidir. Süresi dolmuşsa yenileyebilmem için [bir issue açın](https://github.com/yicheng47/runner/issues/new).

<img src="assets/wechat_group_qr.png" alt="Runner WeChat grubunun QR kodu" width="200" />

## Runner'ı Destekleyin

Runner işinize yarıyorsa, devam eden geliştirme ve bakımını desteklemeyi düşünebilirsiniz.

- [![Sponsor Runner on Ko-fi](https://img.shields.io/badge/Sponsor%20Runner-Ko--fi-FF5E5B?style=for-the-badge)](https://ko-fi.com/yichengwang) — PayPal kullanan uluslararası destekçiler için önerilir.
- [![Sponsor Runner on Afdian](https://img.shields.io/badge/Sponsor%20Runner-Afdian-946BE7?style=for-the-badge)](https://afdian.com/a/runnersh) — WeChat Pay veya Alipay kullanan Çin anakarasındaki destekçiler için önerilir.

## Teşekkürler

- **[GPUI](https://github.com/zed-industries/gpui)** — Zed’in GPU hızlandırmalı Rust arayüz çatısı. GPUI’yi geliştirip açık kaynak olarak yayımlayan Zed ekibine teşekkürler. Runner’ın terminal mimarisinde Zed’in terminal kütüphanelerinden yararlandık.
- **[Ghostty / libghostty-vt](https://github.com/ghostty-org/ghostty)** (MIT) — her bölmenin altındaki terminal emülasyon motoru, VT ayrıştırıcısı, geri kaydırma geçmişi, seçim, arama ve girdi kodlayıcıları.
- **[xterm.js](https://github.com/xtermjs/xterm.js)** — prosedürel kutu çizim glif tablosu MIT bildirimi altında WebGL eklentisinden uyarlanmıştır (`crates/runner-app/LICENSE.xterm`).
- **[Windows Terminal ConPTY](https://github.com/microsoft/terminal)** — Windows derlemeleri Microsoft'un `conpty.dll` ve `OpenConsole.exe` dosyalarını MIT bildirimi altında içerir (`crates/runner-app/LICENSE.conpty`).
- **[Catppuccin](https://github.com/catppuccin/catppuccin)** (MIT), **[Rosé Pine](https://github.com/rose-pine/rose-pine-theme)** (MIT), **[Tokyo Night](https://github.com/folke/tokyonight.nvim)** (Apache-2.0), **[Gruvbox](https://github.com/morhetz/gruvbox)** (MIT) ve **[Solarized](https://ethanschoonover.com/solarized/)** (MIT) — yerleşik uygulama ve terminal temaları (`crates/runner-app/LICENSE.themes`).
- **[Sparkle](https://sparkle-project.org)** — macOS güncelleyicisi.

## Yazar

Runner, **Yicheng Wang** (Jason Wang, 王逸成) — GitHub'da [@yicheng47](https://github.com/yicheng47) tarafından yazılmakta ve sürdürülmektedir.

## Lisans

MIT. Copyright (c) 2026 Yicheng Wang (Jason Wang). Telif hakkı bildirimini koruduğunuz sürece (`LICENSE` dosyasına bakın), Runner'ı iş yerinde ve kapalı kaynaklı ürünlerin içinde de dâhil olmak üzere her şey için kullanabilir, değiştirebilir ve yeniden dağıtabilirsiniz. 2026-08-22 ile 2026-09-22 tarihleri arasında yayınlanan sürümler GPL-3.0-only altında yayınlanmıştır ve bu lisans altında kullanılmaya devam edebilir.
