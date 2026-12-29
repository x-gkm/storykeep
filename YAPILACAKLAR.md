# Yapılacaklar

`[x]` yapıldı ve denendi, `[ ]` bekliyor.

## 1. Kurulum

- [x] PostgreSQL 18 indirildi ve Docker'da çalışıyor (`docker compose up -d db`, yalnızca bu bilgisayardan `127.0.0.1:5432`)
- [ ] İsteğe bağlı: `psql` komutu için `sudo apt install postgresql-client`

## 2. Sunucu düzeltmeleri

- [x] Bağlantı silinince, paylaşılan kutunun karşı tarafın masasındaki eski konumu da siliniyor
- [x] API testleri servisler kapalıyken "ok" demiyor, hata veriyor (bilerek atlamak için `SKIP_API_TESTS=1`)
- [x] Giriş, kayıt ve kullanıcı aramaya deneme sınırı (429 + `Retry-After`)
- [x] `COOKIE_SECURE`, sunucu dışarıya açıksa varsayılan olarak açık
- [x] Görünen ad değişince diğer kullanıcılara canlı bildiriliyor
- [x] Depodan silinemeyen fotoğraflar sonraki temizlikte yeniden deneniyor
- [x] Her düzeltme için test

## 3. Ekran ve kutu büyütme hareketleri

- [x] Ctrl + tekerlek ve trackpad kıstırması sayfayı değil sahneyi büyütüyor
- [x] Kutunun üstünde başlayan iki parmak hareketi kutuyu sürüklemiyor, yakınlaştırıyor
- [x] Yakınlaştırma hızı Windows ekran ölçeğinden (%125, %150) etkilenmiyor
- [x] Aynı miktarda ileri ve geri tekerlek aynı görünüme dönüyor
- [x] Kutu kapalıyken imlecin olduğu yere yakınlaşıyor
- [x] Masa sürüklenirken imlecin altında kalıyor
- [x] Açık kutuya yakınlaşınca kutunun kartı ekrandan taşmıyor
- [ ] Gerçek telefon/tablet ve trackpad ile elle deneme

## 3b. Ortak kullanım ve izinler

- [x] Kutu sahibi her arkadaşına ayrı izin veriyor: **Can look** (sadece bakar), **Can add** (ekler, kendi eklediğini düzenler, taşır), **Can edit** (her şeyi düzenler, kutunun adını ve görünümünü değiştirir)
- [x] Kutuyu silmek ve paylaşmak sadece sahibinde
- [x] İzinler sunucuda denetleniyor, değişince arkadaşın ekranına hemen yansıyor
- [x] Eski paylaşımlar aynı kaldı (Can add)
- [x] İki kişi aynı notu düzenlerse yazılar birbirini silmiyor, ikinci kişi uyarılıyor
- [x] İki kişi kutunun farklı özelliklerini değiştirirse ikisi de kalıyor
- [x] Kutuda o an kimin olduğu görünüyor (kartta ve kutunun etiketinde)
- [x] Not ve fotoğraflara kalp ve yorum
- [x] Silineni geri alma: hemen "Geri al", sonra 30 gün "Son silinenler"
- [x] Türkçe arayüz (tarayıcı Türkçeyse kendiliğinden, menüden değişir)
- [ ] İki gerçek kişiyle elle deneme

## 3d. Zaman kapsülü, mektup, yer

- [x] Kutuyu zaman kapsülü olarak mühürleme: erken açılmıyor, açılınca tekrar mühürlenmiyor
- [x] Mühürlü mektup
- [x] Harita kartı: arama, konumum, tıklayarak işaretleme, Yandex Haritalar'da açma
- [x] Menüde kutu listesi okla açılıp kapanıyor

## 3e. Yükleme sınırı

- [x] Kişi başı 100 MB fotoğraf sınırı, kullanılan alan kartta görünüyor
- [x] Fotoğraflar yüklenmeden önce tarayıcıda küçültülüyor (en uzun kenar 2048 piksel)
- [x] Son silinenler'den kalıcı silme (yer açar)

## 3c. Görüntü

- [x] Ahşap ve teneke dokusu, içte keçe, örtüde kumaş dokusu, kâğıtta lif
- [x] Kutuların altında yumuşak gölge, yandan gelen lamba ışığı
- [x] İlk açılıştaki uzun donma giderildi (bu bilgisayarda 32 saniyeden 4 saniyeye)
- [x] Yavaş cihazda kalite kendiliğinden düşüyor
- [x] Masada tek kutu, diğerleri menüden veya alttaki oklarla seçiliyor
- [x] Kartlar tekerlekle, kıstırmayla veya − / + ile büyüyor, fotoğraf kartta büyük görünüyor
- [x] Taşınan kutu kalkıyor, eğiliyor, masaya iniyor; gölgesi ve ışık masaya bağlı
- [x] Yıpranmış örtü, eski pirinç, köşelere doğru kararan ışık
- [x] Kapitone kadife iç, daha aydınlık masa, daha ağır kutu
- [ ] Telefonda akıcılık denemesi

## 4. Yayına alma (deploy)

- [x] `Dockerfile`, `compose.yaml` (HTTPS proxy + sunucu + PostgreSQL + fotoğraf deposu), `.env.example`
- [x] Kurulum, güncelleme ve yedekleme anlatımı: `docs/deploy.md`
- [x] Docker imajı derlendi ve tüm sistem bu bilgisayarda denendi
- [x] Sunucu seçimi: Render (uygulama) + Supabase (veritabanı ve fotoğraflar), ikisi de ücretsiz
- [x] Veritabanına şifreli (TLS) bağlantı desteği ve `render.yaml`
- [ ] Supabase projesi: Data API kapalı, bağlantı adresi ve S3 anahtarı alındı (adımlar `docs/deploy.md` içinde)
- [ ] Render'da Blueprint ile kurulum
- [ ] Canlı adresin kontrolü
- [ ] Düzenli yedekleme

## 5. Depo

- [x] CI dosyası yazıldı (`.github/workflows/ci.yml`)
- [x] CI GitHub'da çalıştı, testler yeşil
- [x] Değişiklikler `fixes-zoom-deploy` dalında commit edildi
- [x] Dalın GitHub'a gönderilmesi
- [x] Pull request açıldı (#1)
