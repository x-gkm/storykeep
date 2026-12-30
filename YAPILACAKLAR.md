# Storykeep: yaptıklarımız ve yapacaklarımız

Son güncelleme: 30 Aralık 2026. Tik (`[x]`) = yapıldı ve denendi. Boş (`[ ]`) = daha yapılmadı.

## Sırada (daha yapılmadı)

- [ ] Canlı veritabanı için düzenli yedekleme
- [ ] Gerçek telefonda deneme: akıcılık, not yazarken klavye, iki parmak hareketleri, "Bulunduğum yer"
- [ ] iPhone / Safari'de deneme
- [ ] İki gerçek kişiyle, iki ayrı bilgisayarda deneme
- [ ] Proje raporunun (`Storykeep_Project_Report_Draft.docx`) yeni özelliklerle güncellenmesi

## 1. Kurulum ve depo

- [x] PostgreSQL kuruldu (Docker ile, veriler kalıcı)
- [x] Dosya deposu (SeaweedFS), HTTPS proxy ve uygulama tek komutla açılıyor (`docker compose up -d`)
- [x] Yerel adres uyarısız açılıyor: http://localhost:3030
- [x] GitHub'a SSH ile bağlanıldı, dal gönderildi, pull request (#1) `main`'e birleştirildi
- [x] `Dockerfile` ile sıfırdan tam derleme (Render da bunu kullanacak)
- [x] Canlıya alındı (Gökmen)
- [x] GitHub'da otomatik testler (CI) çalışıyor
- [x] Deneme hesapları: `esra_demo`, `gokmen_demo`

## 2. Kutular

- [x] Masada tek kutu, diğerleri menüden veya oklarla seçiliyor, liste okla açılıp kapanıyor
- [x] Kutunun adı, etiketine veya kalem işaretine tıklanınca yerinde değişiyor
- [x] Yakınlaştırma, kıstırma ve kaydırma hareketleri düzeltildi
- [x] Taşınan kutu kalkıyor, eğiliyor, ağırlığıyla masaya iniyor
- [x] Kartlar büyütülüp küçültülebiliyor, yazıları net
- [x] Silineni geri alma: hemen "Geri al", sonra 30 gün "Son silinenler", istenirse kalıcı silme
- [x] Menüdeki "Son silinenler" silinen kutuları ve kutulardan silinenleri tek listede, kalan günle gösteriyor

## 3. Paylaşma ve birlikte kullanma

- [x] Üç izin: bakar, ekler, düzenler (sunucuda denetleniyor, değişince ekrana hemen yansıyor)
- [x] Kutuda o an kimin olduğu görünüyor
- [x] Kalp ve yorum
- [x] Bir kutu en fazla 10 kişiyle paylaşılabiliyor (sahibi hariç)
- [x] Aynı kullanıcı adı veya bulunma adı ikinci kez alınamıyor (büyük/küçük harf, fazla boşluk ve görünmez karakter de sayılıyor)
- [x] İki kişi aynı notu düzenlerse yazılar birbirini silmiyor

## 4. İçerik

- [x] Zaman kapsülü: erken açılmıyor, açıldıktan sonra tekrar mühürlenmiyor
- [x] Mühürlü mektup
- [x] Harita kartı: arama, haritadan seçme, Yandex Haritalar'da açma
- [x] Fotoğraflar yüklenmeden önce küçültülüyor
- [x] Kişi başı 100 MB fotoğraf sınırı

## 5. Görüntü ve dil

- [x] Yazılar koyu ve daha büyük, pasif düğmeler de okunuyor
- [x] Kartlar sade: tek form (Not / Fotoğraf / Yer), az kullanılanlar "⋯" menüsünde, yüzde göstergesi yok
- [x] Konum formu sade: arama ve harita, ad alanı ancak yer işaretlenince
- [x] Menü ve arkadaşlar kartı elindeki kartın üstüne binmiyor; dışarı tıklayınca menü kapanıyor
- [x] Budaklı ahşap, eskimiş teneke, sade kadife iç, yıpranmış örtü, eski pirinç
- [x] Aydınlatılmış masa, masaya bağlı ışık ve gölge
- [x] Kutu adı ve "1 / 3" etiketi koyu deri ve pirinç görünümünde
- [x] Türkçe arayüz, Türkiye saatine göre tarihler
- [x] İlk açılıştaki uzun donma giderildi, yavaş cihazda kalite kendiliğinden düşüyor

## 6. "Canlıya çıkış incelemesi" raporundaki maddeler

Rapor projenin 2 Aralık'taki ilk sürümüne bakmıştı.

Kritik ve yüksek:

- [x] 1. Şifre değiştirme, diğer cihazlardan çıkış, hesap silme. Unutulan şifre: yönetici komutu (`storykeep-server reset-password KULLANICI`)
- [x] 2. Giriş, kayıt ve arama için deneme sınırı
- [x] 3. Yükleme sınırı; fotoğraflar belleğe alınmadan parça parça gönderiliyor
- [x] 4. Güvenli çerez varsayılan olarak açık
- [x] 5. Güvenlik başlıkları (CSP, HSTS, çerçeve engeli) ve sıkıştırma (26 MB yerine 5-6 MB iniyor)
- [x] 6. Sunucu düzgün kapanıyor (SIGTERM)
- [x] 7. Yavaş bağlantı belleği şişiremiyor; uygulama tek sunucuda çalışmalı
- [x] 8. Hata ekranı: 3B yoksa, program inmezse veya çökerse açıklama ve "Yenile" düğmesi
- [x] 9. İstekler zaman aşımına uğruyor, düğmeler kilitli kalmıyor
- [x] 10. Sunucuya ulaşılamayınca boş masa yerine açıklama, kendiliğinden yeniden deneme
- [x] 11. Giriş ve kayıt gerçek HTML formu; klavye: Enter açar, Esc kapatır, Page Up / Down kutu değiştirir, M menü
- [ ] 11b. Kutunun içindekiler ekran okuyucuyla okunamıyor (sadece bildirimler okunuyor)
- [x] 12. Telefonda giriş artık telefonun kendi klavyesiyle (gerçek cihazda denenmedi)

Tasarım ve orta önemdekiler:

- [x] Dik telefon ekranında kutu üstte, kart altta
- [x] Telefonda kartlardaki düğmeler dokununca çalışıyor; yazı alanına dokununca telefonun kendi klavyesi açılıyor (Chrome'un telefon taklidinde denendi)
- [x] İki parmakla eğme, parmak için daha geniş tutma alanı
- [x] Yazı tipleri 1,5 MB yerine 0,14 MB, yüklenirken inen miktar görünüyor
- [x] Gri yazılar daha koyu, hata bildirimleri kapatılana kadar duruyor
- [x] Aynı öğenin iki kez görünmesi, taşınan öğenin geri zıplaması, çift tıklama
- [x] Kaydedilemeyen değişiklik yeniden deneniyor ve kartta yazıyor
- [x] Fotoğraf belleği sınırlı, aynı anda en çok 4 indirme, inmeyen yeniden deneniyor
- [x] Bağlantı kopunca "Yeniden bağlanıyor" rozeti, yeni sürüm çıkınca haber
- [x] Yazılmakta olan not sayfa kapansa da kaybolmuyor
- [ ] Yükleme sırasında yüzde göstergesi ve iptal düğmesi
- [ ] egui'nin kendi yazı tiplerini çıkarmak (emoji için gerekli, bilerek bırakıldı)
