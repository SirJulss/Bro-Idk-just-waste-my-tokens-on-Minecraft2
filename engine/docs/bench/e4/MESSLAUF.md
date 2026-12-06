# E4 · Messprotokoll

## U11 auf Vulkan und DX12 · Arbeitslauf auf `bc9905c9`

Gemessen ab 5.12.2026 auf der GTX 1080 mit Treiber 582.53, Vulkan mit Draw-Pfad A und DX12 mit FXC und Draw-Pfad B. Referenz ist `d4f650594d7424cfb7e7499a9327225fc3c56566`. Im Arbeitsbaum fehlten die L15-Bilder und der A-Gate-Lauf. Der Ausgangsstand stellt seine Legacy-Bibliothek aus den aktuellen E4-Dateien zusammen und ersetzt nur die Lichtbindung und die Adressierung der Bodenkarten. Der Karten-Lauf unten liefert den bildweisen Vorhervergleich. Zwischen seinem `6eaa4dc8` und `bc9905c9` sind die Rendererquellen und die E2/E3-Aufnahmepfade identisch. Die Untersuchung verwendet getrennte Offline-Release-Builds und Caches im Arbeitsbaum.

**Compilervergleich vor der Änderung.** Ein kleiner Messtreiber unter `target/u11-proof` ruft die reguläre `shot`-CLI mit der jeweiligen Release-Bibliothek auf. Er speichert die Debug-Meldung von `wgpu_hal::dx12::device` direkt nach Nagas HLSL-Writer und vor dem Aufruf von FXC. Bei identischer Pipeline-Reihenfolge unterscheiden sich 18 von 25 HLSL-Texten des Renderers (zwei interne wgpu-Stufen zusätzlich, beide gleich). Der größte Unterschied liegt in `fs_lighting`, mit 77.938 Byte bei L15 und 159.956 Byte im Ausgangsstand. Das HLSL enthält dort unter anderem den neuen Zweig um die Spiegelung und den Aufruf von `mirror_sun_core`. Bei der Gegenübersetzung mit FXC (`/Ges`, Shader Model 5.1) unterscheiden sich die Instruktionsblöcke in 13 Stufen. Im Licht-Fragmentshader wächst der SHEX-Block von 101.096 auf 102.320 Byte. Damit steht die Abweichung bereits im Compiler-Eingang und im ausführbaren Shader.

**Änderung.** Die sieben Voxelmodule und ihre transitiven Includes kommen für `new_legacy` aus 16 unveränderten WGSL-Dateien des Referenzarchivs. Der Test `legacy_modules_match_the_expanded_l15_sources` prüft die sieben expandierten Texte einschließlich ihrer Includes. Das allgemeine UI-Overlay war in beiden Versionen identisch und verwendet seine gemeinsame Bibliothek. Für eine separate Overlay-Bibliothek müsste der Konstruktor in `cp-render/src/overlay/mod.rs` die gewählte Quelle entgegennehmen. Für den E4-Kontrollvergleich wurde Kamera 06 vor der Änderung auf Vulkan und DX12 mit dem gesicherten Release-Binary aufgenommen.

**Wiederaufnahme und Auswertung.** Beim erneuten Start nach einer Unterbrechung durch GPU-Arbeit in einem anderen Worktree blieben die elf Vulkan-E2-Bilder und vierzehn Vulkan-E3-Bilder erhalten. Gate 11 meldete für Vulkan die sechs fehlenden Würfelkameras und für DX12 alle 31 fehlenden Dateien mit getrenntem Status `not_measurable`. Die Unit-Tests für die Backend-Zuordnung, den fehlenden zweiten Lauf und einen Grenzwertverstoß bestehen. U17 und U18 werten jetzt `checks.crack_pixels` mit Grenze 0 aus und berichten `checks.enclosed_pixels` und `checks.aperture_pixels` als Diagnosen. Im Test bestehen neun eingeschlossene Pixel bei null Rissen, ein Riss verletzt die Grenze, ohne Risszähler fehlt die Messung. Die alten eingecheckten Routenberichte ergeben für U17 und U18 daher `not_measurable`.

Die 62 Referenz-PNGs liegen vollständig vor. Ein zweiter Aufruf mit `-ImagesOnly` endete mit 0 und ließ alle 62 Änderungszeiten unverändert. Beim ersten Anlegen des eingefrorenen Lichtshaders meldete wgpu `NotFound("lighting_mode")`. Der Aufrufer hatte auch dem Legacy-Shader die E4-Overrides `lighting_mode` und `simple_surface` übergeben. Er übergibt sie jetzt ausschließlich beim Bau des E4-Renderers. L15 verwendet die ursprüngliche leere Konstantenliste.

**Isolierte Gegenprobe auf DX12.** Ein zweiter Build aus `bc9905c9` erhielt ausschließlich für das Legacy-Lichtmodul den expandierten L15-Text mit leerer Konstantenliste. Culling, G-Buffer, TAA und Composite behielten ihre bisherigen Shader. Die beiden roten Kameras 02 und 14 ergaben bereits damit exakt die Referenz-PNGs. Der geänderte Eingang des Lichtpasses reicht also zur Erklärung beider Grenzwertverletzungen. Mit dem vollständigen eingefrorenen Satz stimmen alle 27 HLSL-Texte einschließlich der beiden wgpu-internen Stufen byteweise mit L15 überein. Auch alle 25 erneut kompilierten FXC-Blobs des Renderers sind byte-identisch.

**E4-Kontrolle.** Kamera 06 bei 1920 × 1080 ist auf beiden Backends vor und nach der Änderung byte-identisch. Die PNG-Datei auf Vulkan hat 1.105.631 Byte und SHA-256 `fde7c9a41931fc0728ae7e96667fe094479514fb0aac24f6b8ab39bab3cd564f`. Auf DX12 sind es 1.105.612 Byte und `32f160e0c73e016b9da3a8eb03cfc37dbf3485ccd06a8ef36cee939f473d3912`.

Die Testläufe für U1–U10, U12, U14, U23 und U24 bestehen mit 98 ausgeführten Tests in 29 Einzelaufrufen, alle Exitcodes 0. Die neue Positionsprobe findet 12 von 12 Punkten, die acht Silhouetten haben maximal 0,8231 px Schwerpunktfehler. In der Finsternisprobe beträgt das Leuchtdichteverhältnis im Mondschatten 0,2002 %, am Boden sind Direktlichtverhältnis und Sonnenbeitrag der Himmelsebene 0. Die beiden U23-Transfer-PNGs stimmen für alle 2.073.600 Pixel und als Dateien überein.

Die vollständige DX12-Suite `cargo test --offline -p cp-render -- --test-threads=1` endete mit Exitcode 0 (341 bestanden, sechs bestehende Ignorierungen). Drei Anläufe der Vulkan-A-Referenz wurden um 22:06, 23:31 und 23:43 Uhr während der ersten Flugroute verworfen, als andere Worktrees die GPU nutzten. Aus diesen Versuchen ging kein Wert in die Abnahme ein.

Die offizielle Auswertung der neuen Tests und Positions-/Finsternisproben in einer separaten Berichtskopie meldete U1–U10, U12, U14, U23 und U24 als bestanden. Sternkatalog und Beobachterbericht stammten bei dieser Zwischenauswertung aus dem vorliegenden Berichtssatz. Ohne die A-Referenz lautete U11 trotz der 62 bestandenen Bilder auf `not_measurable`; der E4-Gesamtlauf hatte Exitcode 1.

Am 6.12. endete `check.ps1` auf Vulkan um 01:45 Uhr und im Abschlusslauf um 05:00 Uhr jeweils mit Exitcode 0. Der Formatcheck, Clippy für alle Targets mit `-D warnings` und die Workspace-Tests bestanden. Die Summen einschließlich Dokumentationstests sind in beiden Läufen 1.628 bestanden, 0 fehlgeschlagen und 23 bereits ignoriert. Der standardmäßig ignorierte U11-Bildtest lief gesondert auf beiden Backends im Release-Profil, siehe unten.

**A-Referenz aus dem Git-Archiv.** Der Vulkan-Lauf von 01:52 bis 03:10 Uhr dauerte 4.724,83 s und schrieb alle 29 E3-Einzelberichte sowie `a-gates/acceptance.json`. Gegen die absoluten E3-Grenzen bestanden elf Gates, A1, A6, A9 und A10 lagen außerhalb der Grenzen, fünf Gates sind im internen Bericht als `not run` ausgewiesen. Die acht externen Suiten in `a-gates/external.json` bestanden mit 48 Tests und jeweils Exitcode 0. Das L15-Skript endete mit Exitcode 0. Ein weiterer Standardaufruf endete ebenfalls mit 0 und ließ die Änderungszeiten aller 62 PNGs und beider A-Berichte unverändert.

**Vollständiger L15-Vergleich.** Der Arbeitsstand brauchte für die E3-Abnahme 4.604,39 s. Alle acht externen Suiten bestanden erneut. Der E4-Evaluator meldete für U11 `pass` mit 95 von 95 bestandenen Prüfungen. Alle Zeitwerte hielten die absoluten Grenzen ein. In A1 entsprachen die Zähler von Lochprobe und Prüflauf auf jeder Route der Referenz. Sie betrugen im Flug 243/248 Pixel, im Tiefflug 201/206, im Abstieg 301/301 und auf der Kantenroute 359/381. In A9 lag der Anteil innerhalb der Fade-Grenze in beiden Läufen bei 0,725. In A10 waren P95 und Maximum der Pop-Verschiebung mit 0,5630695 und 1,424586451 Zellen identisch. Für diese Sitzung brauchte der Evaluator keine verschachtelten Zeitpaare.

Mit neu gemessenem Sternkatalog (10.788 Sterne bis 6,5 mag) und Beobachterbericht (332 Blätter, maximale Stufe 0, maximaler Verzögerungsanteil 0) bestanden auch U1–U10, U12, U14, U23 und U24. Der E4-Gesamtbericht aus der isolierten Berichtskopie meldete 19 bestandene Gates, fünf Verletzungen (U13, U15, U16, U22, U25) und zwei fehlende Rissmessungen (U17, U18). Der Gesamtbefehl endete mit Exitcode 1. Die für andere Pakete vorhandenen Routenberichte wurden für diese Auswertung wiederverwendet.

Der reguläre Evaluator hat den Abnahmebericht im Arbeitsbaum mit den neuen A-Messwerten, den externen A-Suiten und dem abschließenden Bildlauf neu erzeugt. Der gesamte U11-Eintrag ist inhaltlich identisch mit der isolierten Abnahme. Gegenüber dem vorherigen Bericht ändern sich die drei Gate-Einträge U11, U17 und U18. Die Fehlerliste für fehlende Referenzdateien ist jetzt leer. Die 29 Einzelberichte des Arbeitsstands liegen unter den im Feld `reports` angegebenen Pfaden in `target/u11-proof/session/engine/docs/bench/e4/e3/`. [Abnahmebericht](acceptance.json) · [A-Messwerte](e3-acceptance.json) · [Externe A-Suiten](e3-tests.json)

**Nach der unabhängigen Prüfung (Lead, 6.12.).** Die Prüfung hat alle 31 Bilder auf beiden Backends selbst nachgemessen (je 0 abweichende Pixel) und die 16 eingefrorenen Dateien byteweise mit `d4f65059` verglichen. Zwei Einordnungen: Der eingecheckte Satz unter `docs/bench/e4/e3/` stammt noch vom 2.12.; maßgeblich für U11 sind `e3-acceptance.json` und `e3-tests.json` dieses Laufs. U17 und U18 stehen nur deshalb auf `not_measurable`, weil die eingecheckten Routenberichte den Risszähler noch nicht haben; mit den Zählern des Geländepakets (28 bzw. 75 Risse) sind beide rot zu erwarten, und die `e4-*-check`-Berichte müssen vor einer Bewertung neu geschrieben werden.

**Bildvergleich.** Auf Vulkan waren und sind 31 von 31 PNGs byte-identisch. Auf DX12 steigt die Zahl von 21 auf 31, innerhalb der unveränderten U11-Grenzen vorher 29 und jetzt 31. Die Tabelle zählt Pixel mit mindestens einem abweichenden Kanal. Vorher betrug die maximale Kanaldifferenz auf DX12 in Würfelkamera 02 und 14 jeweils 2, in den übrigen abweichenden Bildern 1. Nachher beträgt sie in jeder Kamera auf beiden Backends 0. Die ersten Release-Tests endeten mit Exitcode 0 nach 141,49 s auf Vulkan und 277,45 s auf DX12. Der Abschlusslauf bestätigte alle 62 PNGs und Exitcode 0 nach 134,79 s bzw. 258,23 s. [Einzelmessungen beider Backends](u11-tests.json)

| Szene und Kamera | Vulkan vorher | Vulkan nachher | DX12 vorher | DX12 nachher |
|---|---:|---:|---:|---:|
| hills 00 | 0 | 0 | 0 | 0 |
| hills 01 | 0 | 0 | 0 | 0 |
| hills 02 | 0 | 0 | 0 | 0 |
| hills 03 | 0 | 0 | 0 | 0 |
| hills 04 | 0 | 0 | 0 | 0 |
| hills 05 | 0 | 0 | 0 | 0 |
| hills 06 | 0 | 0 | 0 | 0 |
| hills 07 | 0 | 0 | 0 | 0 |
| structures 00 | 0 | 0 | 0 | 0 |
| structures 01 | 0 | 0 | 0 | 0 |
| structures 02 | 0 | 0 | 0 | 0 |
| cube 00 | 0 | 0 | 52 | 0 |
| cube 01 | 0 | 0 | 34 | 0 |
| cube 02 | 0 | 0 | 9.645 | 0 |
| cube 03 | 0 | 0 | 0 | 0 |
| cube 04 | 0 | 0 | 112 | 0 |
| cube 05 | 0 | 0 | 0 | 0 |
| cube 06 | 0 | 0 | 11 | 0 |
| cube 07 | 0 | 0 | 0 | 0 |
| cube 08 | 0 | 0 | 0 | 0 |
| cube 09 | 0 | 0 | 0 | 0 |
| cube 10 | 0 | 0 | 0 | 0 |
| cube 11 | 0 | 0 | 0 | 0 |
| cube 12 | 0 | 0 | 0 | 0 |
| cube 13 | 0 | 0 | 6 | 0 |
| cube 14 | 0 | 0 | 2.540 | 0 |
| cube 15 | 0 | 0 | 375 | 0 |
| cube 16 | 0 | 0 | 0 | 0 |
| cube 17 | 0 | 0 | 0 | 0 |
| cube 18 | 0 | 0 | 16 | 0 |
| cube 19 | 0 | 0 | 25 | 0 |

**Referenz neu erzeugen.** Im Verzeichnis `engine/` baut der erste Befehl das Git-Archiv offline mit eigenem Cargo-Ziel. Er rendert pro Backend elf E2-Bilder bei 1920 × 1080 und zwanzig E3-Bilder bei 1280 × 720 nach `target/u11-baseline/{e2,e3}` bzw. `target/u11-baseline-dx12/{e2,e3}`. Die beiden Vulkan-A-Referenzsuiten schreiben nach `target/u11-baseline/a-gates/`. Vorhandene Ergebnisse werden übernommen. Für eine neue Sitzung auf einem anderen Rechner oder Treiber erneuert `-Force` alle Referenzen. Mit `-ImagesOnly` lassen sich beide Bildsätze unabhängig vom Zeitlauf fertigstellen. Der zweite Befehl prüft die Bilder mit dem Arbeitsstand und schreibt je Backend den Exitcode und alle 31 Bildmessungen.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File crates/cp-app/src/universe/measure/u11-baseline.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File crates/cp-app/src/universe/measure/test-gates.ps1 -Gate 11 -OutputFile docs/bench/e4/u11-tests.json
```

Bei Gate 11 gelten selbst gesetzte `E2_REFERENCE` und `E3_REFERENCE` für das mit `CP_BACKEND` gewählte Backend (standardmäßig Vulkan). Das zweite Backend verwendet seine eigenen Referenzordner. Ältere E3-Exporte mit Kameratitel nach der Nummer werden erkannt. Fehlt das Standardbild und gibt es mehrere Titel für dieselbe Nummer, meldet der Lauf die Kamera als nicht messbar.

Für einen neuen vollständigen L15-Vergleich misst der folgende Aufruf anschließend auch die A-Gates des Arbeitsstands und schreibt den E4-Gesamtbericht.

```powershell
$env:CP_BACKEND = 'vulkan'
$env:CP_CACHE_DIR = Join-Path (Get-Location).Path 'target/u11-cache'
$env:CP_E4_EVALUATE_REPORTS = $null
$env:CP_E4_REUSE_REPORTS = '1'
$env:CP_E4_REFRESH_REPORTS = 'e3-tests,e3-acceptance'
cargo run --offline --release -p cp-app --bin cpe -- universe bench --acceptance
```

## Himmel nach L30 · 5.12.

Am Start der §8.3-Nacht (Tick 214.800) tragen Glacia und Zephyr zusammen rund 2,89 × 10⁻⁵ zu E_eff bei. Die vorgeschriebene Belichtungsmessung einschließlich Planeten ergibt P = 14.607. Damit liegen viele Sternkerne nahe der Nachweisgrenze. 245 von 249 Kandidaten erreichen acht Displaycodes. Für den schwächsten Teil der Schwenkspuren wirkt sich die 8-Bit-Ausgabe entsprechend stark aus. Der Ringmedian auf schwarzem Himmel ist null, die Maxima der rohen und der hintergrundbereinigten Aufnahme betragen beide 12,354 %. Die AgX-Kontrolle allein ergab 2,445 %, das Maximum aller isolierten Spuren vor dem Composite 5,141 %. Diese Zahlen gehören zu unterschiedlichen Kontrollen. AgX und das ortsfeste Ausgabedither liegen im gemeinsamen `composite()`, das auch der E2/E3-Einstieg aufruft. Ein Eingriff dort braucht einen eigenen E4-Pfad und einen bytegleichen U11-Vergleich.

Die Sonde sucht für Sternzahl und Schwenk den frühesten Tick minimaler horizontaler Beleuchtungsstärke durch reflektierende Körper zwischen abendlichem −20°-Durchgang und Sonnenaufgang, mit Kiesel unter dem Horizont. Am Nachtstart werden beide Größen zusätzlich gemessen. Der Zenit bleibt am bisherigen −20°-Durchgang. Beim Planetenpunkt bewertet die Auswertung die rohe 5×5-Summe, der Ring im 16-px-Glanz bleibt als Diagnose erhalten. Der Ein-/Aus-Vergleich prüft die Entfernung genau eines Punktes.

Die unabhängige CPU-Gegenrechnung am §8.3-Standort (−679,5 / 1.584,5 / 20.485,7 m) prüfte jeden der 191.684 Ticks im Intervall [185.226, 376.910). Das Minimum kommt genau einmal vor, bei **375.301**. Cinder, Ignis, Thalassa und Relikt liefern dort zusammen 3,149959 × 10⁻⁶. Die Sonne steht bereits bei −1,339226°; bis Sonnenaufgang bleiben 26,82 s. Am Start tragen Glacia 2,847495 × 10⁻⁵ und Zephyr 4,150189 × 10⁻⁷ bei. Am bewerteten Zenit-Tick 352.883 stehen Ignis, Thalassa und Relikt über dem Horizont. L30 minimiert ausschließlich das Licht der Reflektoren. Die Dämmerung geht weiterhin in die tatsächliche Belichtung der Aufnahme ein.

**U16 bleibt rot.** In der neuen Vulkan-Aufnahme beträgt P am Reflektorminimum 18,731. Keiner der 58 Katalogkandidaten erreicht im Ein-/Aus-Vergleich acht Displaycodes. Ohne bestätigten Stern sind weder Stillstand noch Schwenk dort messbar. Die 300-Sterne-Schwelle ist verfehlt und der Schwenk steht auf `null`. Am Nachtstart bestätigen sich 245/249 Sterne, 238 vollständige Spuren streuen im Schwenk bis 12,354 % bei erlaubten 2 %, im Stillstand 0,001391 bei erlaubten 1/255. Mittags bestätigen sich 0/46. Am vorgeschriebenen −20°-Durchgang misst der Zenit 1,8514 × 10⁻⁹ (Grenze 10⁻⁸). Am Nachtstart betrug die Zenitradiance auf `539a7985` 5,925 × 10⁻⁷. Mit Kiesel als einziger Quelle der Mondaufhellung sind es 1,3154 × 10⁻⁹. [Vulkan-Sonde](probe-shimmer.json)

| Planetenpunkt | Ein/Aus (Codes) | Stillstand σ | Schwenk roh | 9×9-Ring (Diagnose) |
|---|---:|---:|---:|---:|
| Nachtstart, Zephyr | 255 | 0 (Kern gesättigt) | 0,4624 % | 3,6247 % |
| Reflektorminimum, Cinder | 46 | < 10⁻¹⁵ | 0,1596 % | 1,4681 % |
| Reflektorminimum, Relikt | 2 | < 10⁻¹⁵ | 0,1508 % | unbestimmt |

Alle drei rohen Punktschwenks unterschreiten 2 %. Die Auswertung wendet den Schwenkzeitpunkt aus L30 (2) auch auf die Planetenpunkte an. Ihr Stillstand wird am Nachtstart bewertet. Bei Zephyr liegt der 9×9-Ring im 16-px-Glanz. Bei Relikt ergibt der Abzug keinen positiven Mittelwert.

**Isolierter Stern.** Das Maximum von 5,141 % gehört zu V = 2,419 bei (1.242,62 / 1.040,16 px). Der Fragmentshader liest am Ausgabepixel die Alpha-Transmission des aufgelösten Vordergrunds und multipliziert damit dessen Anteil am Sternkern. In den 25 Pixeln der Apertur lag T über 64 Frames zwischen 0,2593 und 0,8560. Für jedes dieser Pixel lässt sich die Multiplikation rückgängig machen. Die Streuung der so rekonstruierten 5×5-Summe beträgt 0,490 %. Der Vordergrund erklärt den Ausschlag; eine sternweit konstante Transmission würde einen teilweise verdeckten Kern auch über Gelände- und Wolkenkanten hinweg gleichmäßig gewichten und §6.4 verletzen. Der U8-Kantentest prüft die pixelweisen Faktoren 0, ½ und 1. Der größte Fehler im dekodierten Aufnahmebild betrifft einen anderen Stern (V = 3,110, HDR 0,632 %, isoliert 0,633 %).

**Zeitmessung und Rohdaten.** `pair/run.ps1 -SkyPasses` startet den Treiber über `pair/gpu-run.ps1`. Unter Windows fragt der Wächter vor dem Start und während des Laufs alle 1,5 s die GPU-Prozesse mit `nvidia-smi` ab. Bei fremder GPU-Nutzung wartet der Paarvergleich an den Haltepunkten der Vorbereitung. Beginnt die Konkurrenz während der Zeitmessung, verwirft der Wächter den Versuch und wiederholt den gesamten Lauf. Nur ein vollständiger Durchlauf veröffentlicht die Datei. Die vier historischen L26-CSV sind bytegleich aus dem früheren Archiv übernommen. `vulkan-zoom.csv` entstand vor Einführung des Haltepunkts, mit derselben Messschleife. `e4-night-dx12-himmel.json` ist eine Ergänzung; die reguläre Auswertung liest `e4-night.json` (Vulkan).

**U22, Referenzprüfung.** Die ersten vier L30-Wiederholungen des historischen Paarvergleichs sind verworfen. Ein gemeinsam verwendetes Cargo-Target hatte Objektdateien aus der Panorama-Kontrolle für die historische Referenz wiederverwendet. Erkennbar war das an den Warnungen über unbenutzte Sterngrafikpipelines und an identischen Binärhashes zweier verschiedener Einzelkontrollen. `run.ps1` trennt jetzt Referenzobjekte, Compilerwrapper und Treiber pro Quellarchiv. Alle 405 geprüften Quelldateien und Cargo-Manifeste des Referenzarchivs stimmen mit den Git-Blobs von `6eaa4dc8` überein. In den beiden Kontrollarchiven weicht jeweils nur `sky/mod.rs` von `040894a1` ab. Die daraus separat gebauten Einzelprogramme haben die SHA-256-Präfixe `4dc89c5f` (Clear) und `32b6e9f9` (Panorama), der Produktions-Release `4f1b7778`. Die vier originalen L26-Dateien stammen aus dem überprüften vorigen Paket.

**U22, gepaceter Vulkan-Lauf.** Der neue vollständige Nachtbericht ergibt unter Last Median 0,098304 ms und P99 0,985088 ms für den Himmelspass, `p99_all` 0,986112 ms bei einer fehlenden Probe von 3.601. Das Budget von 0,25 ms ist rot. Der Gesamtframe erreicht im P99 6,8504 ms, der langsamste Frame 12,9037 ms. Kein Frame kam verspätet. Die Zeiten aus L26 bleiben als historische Paar- und Einzelmessungen unten erhalten. [Aktueller Vulkan-Nachtbericht](e4-night.json)

**U22, ergänzender DX12-Nachtlauf.** Median 0,080896 ms, P99 0,412672 ms, `p99_all` 0,415744 ms. Diesmal fehlt einer von 3.601 Zeitstempeln (vormals 133). Das 0,25-ms-Budget bleibt rot. Gesamtframe P99 6,096 ms, Maximum 12,417 ms, kein verspäteter Frame. [DX12-Zusatzbericht](e4-night-dx12-himmel.json)

Die Vulkan-Clear-Kontrolle ergibt Median/P99 0,003072/0,004096 ms, ihr Maximum beträgt 0,006144 ms. Für denselben Augenblick im Paar benötigt der vollständige Renderer 0,066560/0,075776 ms (eine Überschreitung in 3.601 Posen). Das belegt, dass die vollständige Route synchron auf dieser GPU innerhalb des P99-Budgets zeichnen kann. Der gepacete Zeitstempel oben bleibt für die Nacht maßgeblich. [Vulkan-Clear-Kontrolle](pair/l30/vulkan-night-clear.csv)

In der Vulkan-Kontrolle mit Panorama liegen Median/P99 bei 0,059392/0,066560 ms. Der vollständige Pass im selben Paar benötigt 0,066560/0,073728 ms. Das Panorama erreicht im Median 89,7 % der Zeit der vollständigen Pose. Der paarweise Aufschlag für Sterne und Punkte beträgt im Median 0,007168 ms, im P99 0,010240 ms. [Vulkan-Panoramakontrolle](pair/l30/vulkan-night-panorama.csv)

| Backend, Pass | `6eaa4dc8` Median/P99 (ms) | L30 Median/P99 (ms) | L30 über Budget | Beide über Budget |
|---|---:|---:|---:|---:|
| [Vulkan, Nacht](pair/l30/verified/vulkan-night.csv) | 0,069536 / 0,078848 | 0,066560 / 0,075776 | 0/3.601 | 0 |
| [DX12, Nacht](pair/l30/verified/dx12-night.csv) | 0,095232 / 0,368608 | 0,092160 / 0,387072 | 541/3.601 | 540 |
| [Vulkan, Galaxie](pair/l30/verified/vulkan-zoom.csv) | 0,269312 / 0,611328 | 0,275456 / 0,618464 | 72/701 | 54 |
| [DX12, Galaxie](pair/l30/verified/dx12-zoom.csv) | 0,299008 / 0,634880 | 0,279552 / 0,618496 | 93/701 | 93 |

Im bestätigten DX12-Paar überschreiten beide Renderer auf den ersten 540 Posen gemeinsam das Budget. Beim aktuellen Renderer folgt nur noch eine einzelne Überschreitung in Frame 1.622. Das Muster unterscheidet sich von den überwiegend einzelnen historischen Spitzen und vom 450-Frame-Block an anderen Posen im Clear-Vergleich.

Die DX12-Panoramakontrolle ergibt Median/P99 0,073696/0,095232 ms, der vollständige Pass 0,081920/0,109568 ms. In Frames 1.000–1.017 überschreitet der vollständige Pass 18-mal, davon 17-mal bereits das Panorama. Der paarweise Aufschlag für Sterne und Punkte beträgt im Median 0,007168 ms, im P99 0,016384 ms. Median des Panoramaanteils je Pose 90,4 %. Damit ist die Arbeit an den Sternkernen für die meisten dieser Spitzen entbehrlich. [DX12-Panoramakontrolle](pair/l30/dx12-night-panorama.csv)

Beim Galaxievolumen liegen in diesem Lauf beide Backend-P99 bei rund 0,6185 ms, etwa 0,0185 ms über Budget. Auch die historische Referenz überschreitet in beiden Paaren. Die in L26 gemessenen 0,5334/0,5325 ms lassen sich unter den aktuellen Bedingungen nicht bestätigen. Der gepacete Zoom-Einzelbericht stammt noch vom älteren Stand.

Im DX12-Wiederholungslauf mit Taktaufzeichnung lagen alle 3.601 zeitlich zugeordneten Messpunkte in P0, mit mindestens 1.500 MHz Grafik- und 5.005 MHz Speichertakt. Der Abstand zur nächsten Taktprobe betrug höchstens 56 ms. Median/P99 lagen bei 0,075776/0,084992 ms für die Referenz und 0,071680/0,074752 ms für den aktuellen Pass. Keine Pose überschritt. Der direkte Paarvergleich ohne Taktaufzeichnung oben bleibt die Hauptmessung. [Zeitpaare](pair/l30/clocks/dx12-night.csv) · [GPU-Takt](pair/l30/clocks/dx12-night-gpu.csv)

Auf Vulkan lag der P99 derselben Wiederholung bei 0,105472 ms für die Referenz und 0,101376 ms für den aktuellen Pass. Die nächstgelegene Taktprobe lag für alle 3.601 Posen innerhalb von 57 ms. Bei 1.000–1.499 MHz Grafik (1.206 Posen) maß der aktuelle Pass Median/P99 0,089088/0,102400 ms, ab 1.500 MHz (2.395 Posen) 0,067584/0,072704 ms. Der Speichertakt lag durchgehend bei 5.005 MHz. [Zeitpaare](pair/l30/clocks/vulkan-night.csv) · [GPU-Takt](pair/l30/clocks/vulkan-night-gpu.csv)

**60-Hz-Kontrolle der Vordergrundtransmission.** Das dritte Quellarchiv entsteht mit `clear-control.ps1 -Revision 040894a1 -TransmissionOnly -Directory target/l30-transmission`. Der Nachtshader liest dort pro Pixel die bestehende aufgelöste Alpha-Transmission und schreibt sie als Grauwert ins volle HDR-Ziel. Himmelskarte, Extinktionsrechnung, Sternkerne und Planetenpunkte entfallen. Auf DX12 misst allein dieser Kontrollpass Median/P99 0,064512/0,330752 ms, `p99_all` 0,332800 ms. Von 3.601 Frames haben 3.600 einen Zeitstempel. Auf Vulkan misst dieselbe Kontrolle 0,060416/0,285696 ms, `p99_all` 0,285696 ms (3.600/3.601 Zeitstempel). Damit überschreitet der Vollbildpass die 0,25 ms in diesem Lauf schon ohne astronomische Shaderarbeit. Die Kontrolle schreibt andere Farbwerte. Aus ihrer Zeit lässt sich keine allgemeine Bandbreitenuntergrenze ableiten.

Die getrennten DX12-Kontrollläufe bei 60 Hz messen für Clear/Store allein Median/P99 0,006144/0,009216 ms, für das Panorama 0,089088/0,384000 ms und für den vollständigen Pass 0,070656/0,374784 ms. Die Reihenfolge der beiden höheren Werte wechselt gegenüber dem synchronen Paarvergleich. Die P99 verschiedener Läufe lassen sich daher nicht als Kosten einzelner Zeichenbefehle voneinander abziehen.

Auf Vulkan messen die entsprechenden Läufe für Clear/Store 0,003072/0,006144 ms, für das Panorama 0,066560/0,089088 ms und vollständig 0,068608/0,103424 ms. Derselbe vollständige Produktions-Release lieferte im regulären Nachtbericht 0,098304/0,985088 ms. Die schnellere Wiederholung bleibt als Zusatzmessung ausgewiesen. Für beide Backends gilt: Der separate Vollbildpass mit Zugriff auf das aufgelöste Bild und HDR-Ausgabe reicht aus, um unter diesen Bedingungen das Budget zu überschreiten. Die GPU-Zeitstempel trennen dabei Speicherzugriff, Synchronisation zwischen Pässen und Unterbrechungen durch den Treiber nicht. Für diese Aufteilung wäre eine GPU-Ablaufaufzeichnung nötig. Eine Zusammenlegung des E4-Himmelspasses mit dem Composite beträfe `voxel/renderer.rs` und einen E4-eigenen Composite-Pfad außerhalb dieses Pakets.

**DX12-Kontrolle ohne Zeichnen.** Auf 3.601 gleichen Posen misst die Clear/Store-Referenz Median/P99 0,004096/0,006144 ms, der vollständige Pass 0,081920/0,555008 ms. Selbst der leere Pass hat einzelne Ausreißer (19 über 0,25 ms, Maximum 1,921024 ms). Beim vollständigen Pass überschreiten 505 Posen, zehn davon gleichzeitig mit der Kontrolle. In den Frames 325–774 liegt sein Median je 25er-Gruppe bei rund 0,35 ms, der Referenzmedian bei 0,005–0,006 ms. Alle 450 dieser Posen liegen im vollständigen Pass über Budget. In den historischen L26-Paaren überschritten an denselben Posen nur drei, der Median lag bei 0,070656 ms. Die CPU-Gegenrechnung für alle Nachtposen schließt die gepolsterte Sonnenscheibe samt Korona in 3.601/3.601 Fällen aus. Allein das Öffnen und Leeren des Ziels erklärt diese Häufung nicht. [Zeitpaare](pair/l30/dx12-night-clear.csv)

Für die DX12-Kontrollen erzeugt `pair/clear-control.ps1 -Revision 040894a1 -Directory target/l30-clear` ein separates Quellarchiv. Die Referenz führt dort den Sky-Pass mit demselben Renderziel, Clear/Store, Vordergrund, Kamerapfad und Zeitstempeln aus. Nur die Zeichenbefehle fehlen. Mit `-Panorama -Directory target/l30-panorama` bleibt der Hintergrund-Zeichenbefehl erhalten. `pair/run.ps1 -SkyPasses -Route night -Backend dx12 -Reference target/l30-clear` vergleicht eine solche Kontrolle mit dem vollständigen Renderer je Pose. Die historischen 99 Überschreitungen des Kandidaten verteilen sich auf beide Reihenfolgen. Die Referenz überschritt an 108 Posen, davon 15 gemeinsam mit dem Kandidaten. Ihr P99 schwankte zwischen zwei Läufen von 0,942 auf 1,876 ms bei gleichem Median von 0,069 ms. In 76 der 99 Überschreitungen liegen beide unmittelbar benachbarten Kandidatenframes wieder im Budget. Die längste Folge dauert sechs Frames. Der Median der jeweils 15 vorherigen und folgenden Frames erreicht selbst am ungünstigsten Ausreißer nur 0,095232 ms, im Median der Ausreißer 0,066560 ms. Der historische gepacete Lauf meldet konstant vier Planetenpunkte, 3.568–4.992 eingereichte Sterne und keine Kameraschnitte.

Für die gepaceten Kontrollen aus `engine/` jedes Archiv mit eigenem Target bauen, etwa `cargo build --offline --release -p cp-app --bin cpe --manifest-path target/l30-transmission/engine/Cargo.toml --target-dir target/l30-transmission/paced-build`. Im gewählten `CP_BACKEND` und mit lokalem `CP_CACHE_DIR` lautet der Aufruf `docs/bench/e4/pair/gpu-run.ps1 -Executable target/l30-transmission/paced-build/release/cpe.exe -DriverArgs @('universe','bench','--route','night','--out') -OutputFile target/dx12-transmission.json -ClockOutput target/dx12-transmission-gpu.csv`. Die GPU-Passzeiten enthalten alle gültigen Zeitstempel. Nach der getakteten Route folgen noch Generationsstichproben und ein separater Beleuchtungs-Replay. Die Schreibzeit des Einzelberichts erlaubt deshalb keine Zuordnung der Taktproben zu den gemessenen Frames. Bei den Paarläufen mit `-ClockTrace` ermöglicht `pair_end_unix_ms` diese Zuordnung. [60-Hz-Kontrollwerte](pair/l30/paced-controls.csv)

**Vertragspflege durch den Lead.** §3.8 benötigt Bake-Version 2, das vollständige Leuchten ab 150 pc und den Rest V > 6,5 zwischen 50 und 150 pc. In §6.4 gehört dieselbe Aufteilung in die Katalog-v2-Notiz. §9 U16 benötigt beide Messzeitpunkte, die rohe Planetenapertur und die Diagnosen für Nachtstart, Ring, Rohsignal und isolierte Transmission. Dazu gehören die rohe Sternsumme (`pan_display_raw_relative_std_max`) und die rohe Punktsumme (`pan_raw_relative_std`). Die bisherigen „proposed L25“-Beschriftungen im U16-Zweig von `evaluate.rs` sind auf L26/L30 berichtigt. Offen bleibt für den Lead, wie das Reflektorminimum in der Morgendämmerung mit dem Nachweis von 300 Sternen vereinbar sein soll. Die Messung verwendet die unveränderten Schwellen.

**Prüfläufe.** Release-Build und Clippy für cp-app/cp-render mit `--all-targets -- -D warnings` endeten mit 0. U1–U6 und U24 bestehen mit 13/5/2/13/3/19 und 1 Test. Beim ersten U1-Lauf unter parallelem Linken maß die elliptische Bahn 267,8 ns/Zustand (Teilbefehl 101). Nach Ende der Builds ergab die vollständige Wiederholung 108,0 ns elliptisch und 645,5 ns hyperbolisch, alle drei Teilbefehle 0.

Der L26-Einheitstest ruft die Himmelsberechnung mit den Ephemeriden des Heimatsystems auf. Bei Glacia über dem Horizont und Kiesel darunter bleiben Zenit, Horizont und Sonnenuntergang bei exakt 6 × 10⁻⁹. Beide Geländekanäle steigen in allen drei Farbkomponenten gegenüber der Gegenprobe ohne Reflektoren. Dieser Test, die Tickauswahl, die Apertur am Bildrand und die U16-Auswertung bestanden gemeinsam ohne GPU (4 Tests, Exitcode 0).

Der vollständige cp-render-Lauf auf DX12 mit einem Testthread bestand am 6.12. mit Exitcode 0 (340 bestanden, sechs bereits vorher standardmäßig ignoriert). U7, U8, U9, U10 und U23 bestehen auf Vulkan mit 19/12/2/1/5 Release-Tests. Alle Teilbefehle endeten mit 0.

`powershell -NoProfile -ExecutionPolicy Bypass -File check.ps1` bestand auf Vulkan mit Exitcode 0 (Workspace-Formatprüfung, Clippy mit `-D warnings`, 1.630 bestandene Tests, 23 bestehende standardmäßig ignorierte Tests, ein Testthread). Die Vulkan-Schwenksonde erzeugte in zwei Läufen bytegleiche Daten. Die beiden regulären Nachtmessungen endeten mit 0. Die anschließende Auswertung der Abnahmeberichte endete erwartungsgemäß mit 1, 18 von 26 Gates bestehen. U11 steht wie am Eingang dieses Worktrees wegen der fehlenden L15-Referenz auf `not_measurable`.

**Stand der übrigen Einzelberichte.** Die Rohberichte der anderen Pakete liegen auf ihren jeweiligen Messständen. Für die Abnahme sind `e4-kiesel`, `e4-kiesel-check`, `e4-thalassa`, `e4-thalassa-check`, `e4-transfer`, `e4-transfer-check`, `probe-holes` und `e4-telescope` nach den Gelände- und TAA-Arbeiten zu erneuern. Für die übrigen Bild- und Zeitmessungen sind `e4-zoom`, `e4-eclipse`, `e4-observer`, `probe-switch`, `probe-eclipse`, `probe-phases`, `probe-handover`, `inspection-transfer` und `inspection-resources` ältere Stände. `inspection-zoom` enthält bereits L27. `probe-positions` und `inspection-telescope` stammen aus der Nachmessung der Lead-Review. `inspection-observer` und `naked-eye-catalogue` sind ebenfalls übernommen. Die gespeicherten Testprotokolle `u1`–`u12`, `u14`, `u23`, `u24` und `u26-tests.json` sowie `e3-tests.json`, `e3-acceptance.json` und die E3-Referenzdaten sind nicht neu geschrieben. Die lokalen Wiederholungen stehen gesondert im Prüfstand.

## Himmel nach L26 · 5.12.

Ausgangspunkt ist `6eaa4dc8`. Die Nachtbedingung in der Route und der erste −20°-Durchgang mit Kiesel unter dem Horizont entsprechen bereits dem Review. Die Blickrichtung bei t = 0 stammt wieder aus `539a7985`. Der Schwenk dreht um die Hochachse der Kamera. Nur Kiesel trägt zu den drei Himmelsfarben bei, alle reflektierenden Körper weiterhin zur Geländebeleuchtung. Der frühere Bericht zählte 1.166 Sterne und maß 8,684 % Schwenkstreuung in der zenitnahen Sicht während der planetenfreien Nacht. Die Wiederherstellung von Sicht und Termin ändert die beobachtete Sternpopulation.

**Zenit.** Der Unterschied am selben Durchgang stammt vom Zeitpunkt innerhalb der Dämmerungsblende. Die alte Ganzsekundenprobe bei 77.928 s entspricht Tick 4.675.680. Die Gegenmessung auf Vulkan ergibt −19,964086° und 4,19076 × 10⁻⁷ gegenüber 4,192 × 10⁻⁷ auf `539a7985`. Der Mischfaktor `smoothstep(−20°, −6°, Sonnenhöhe)` beträgt dort 1,971 × 10⁻⁵. Nur 44 Ticks (0,733 s) früher liegt die Sonne bei −20,000495°, der Mischfaktor ist genau null. Der Nachtboden nach Gain beträgt 6 × 10⁻⁹ / 4,1 = 1,4634 × 10⁻⁹. Zusammen mit dem diffusen Himmel ergaben sich damals 1,9468 × 10⁻⁹ (Faktor 215), mit Bake v2 an diesem Termin 1,8348 × 10⁻⁹. Beide Termine sind planetenfrei. Die bewertete erste Nacht mit Kiesel unten liegt bei Tick 352.883, −20,000493° und 1,8514 × 10⁻⁹.

**Katalog.** Der äußere Radius von `observed_sky` und der Beginn des vollständigen diffusen Sternlichts verwenden dieselbe 150-pc-Konstante. Zwischen 50 und 150 pc trägt jede Klasse der deterministischen Leuchtkraftverteilung nur auf der Wegstrecke bei, auf der ihr V über 6,5 liegt. Vier Abschnitte zu 25 pc erfassen die lokale Dichte und die Extinktion. Der Cache-Schlüssel wechselt auf Bake-Version 2. Ein neuer Test neben dem L7-Digest pinnt den gebackenen RGB-Poltexel einschließlich der schwachen Restpopulation. Im 1024²-Laufcache sinkt die lineare Rec.-709-Leuchtdichte des Texels (512, 512) von 9,13159 × 10⁻⁹ auf 6,54738 × 10⁻⁹ (−28,3 %, nach der gemeinsamen Skalierung 4/E☉).

**U16 bleibt rot.** In der ursprünglichen Sicht bestätigen sich nachts 245 von 249 Kandidaten und mittags 0 von 48. Der Nachtwert für die Vorbelichtung ist 14.607. Ein weißer Stern mit V = 6,5 hätte in der Bildmitte selbst bei voller Transmission und ohne atmosphärische Extinktion nur 0,002585 vorbelichtete Einheiten über den gesamten Kern. Von 245 Sternen bleiben 238 über alle 64 Frames mit vollständiger Apertur im Bild. Das Maximum der Streuung beträgt 12,354 % mit und ohne Hintergrundabzug. Am betroffenen Stern (V = 3,110, Start bei 635,83 / 721,60 px) streut dieselbe Apertur im vollständig eingereichten HDR-Bild um 0,632 %, isoliert um 0,633 %. Im dekodierten Aufnahmebild schwankt sie zwischen 0,004769 und 0,008207. Der große zusätzliche Ausschlag entsteht also zwischen HDR und 8-Bit-Aufnahme. Das Maximum über alle isolierten Sterne liegt bei 5,141 %. Der Stillstand der Sterne besteht mit 0,001391 bei erlaubten 1/255. Zephyr vor dem vollständigen Vordergrund erreicht 255 Codes Ein-/Aus-Kontrast und 0 Streuung im Stillstand. Beim Schwenk misst die rohe Summe 0,462 %, nach lokalem Abzug 3,625 %. [Einzelmessung](probe-shimmer.json)

Eine Rechenkontrolle trennt den Einfluss der Anzeigekurve von der Wolkentransmission. Ein weißer Einzelstern vor Schwarz hat in der auf Eins normierten 5×5-Gaußverteilung (σ = 0,6 px) in jedem Frame die vorbelichtete Summe 0,030. Über 64 Schritte von 0,3 px ab Subpixelposition (0,1 / 0,5) liefert die bestehende AgX-Kurve nach der Verteilung 0,003301 bis 0,003534 lineare Display-Leuchtdichte, σ/Mittel = 2,445 %. Diese Kontrolle enthält weder Dithering noch 8-Bit-Rundung. Sie erklärt einen Beitrag zur Streuung. Die tatsächliche Aufnahme bleibt maßgeblich.

Die Diagnose nach unabhängiger Prüfung steht im Abschnitt zu L30. Die Belichtungsregel, der physische Stern-Gain von 1 und der Nachweis ab acht Displaycodes gelten weiterhin.

**U22, Verfahren.** Die Galaxiestrahlen ohne sichtbare Sonne werden an den drei Eckpunkten ins galaktische System transformiert. Die optische Länge wird pro Pixel berechnet, die Zahl und Lage der 32 Volumenproben bleiben erhalten. Die Himmelskarte spart die Normalisierung vor der Oktaprojektion. Die Normierung der 5×5-Kerne wird einmal pro Splat-Eckpunkt berechnet. Vier gepolsterte Frustum-Seiten begrenzen den Aufwand für die Sonnenscheibe samt Korona. Die Zeitpaare vergleichen `6eaa4dc8` mit diesem Stand. Beide Renderer erhalten für jeden Frame die Orientierung der wiederhergestellten Route, auch beim Aufwärmen. Der im selben Prozess verschachtelte Vergleich wechselt die Reihenfolge Alt/Neu pro Frame. Er verwendet die Zeitstempel des vollständigen Sky-Passes bei 1920 × 1080. Für die Nacht werden alle 3.601 Posen verwendet, für das Galaxienvolumen alle Zoom-Posen ab 300 pc wie bei U22. Die synchrone Einreichung mit deterministischem Streaming dient dem Paarvergleich. Die gepacete Abnahme folgt separat. Aufruf aus `engine/` mit `docs/bench/e4/pair/run.ps1 -Reference target/e4-sky-base -SkyPasses -Route <night|zoom> -Backend <vulkan|dx12>`. Das Referenzverzeichnis enthält den Ordner `engine` aus dem Git-Archiv von `6eaa4dc8`.

**U22, Paarmessung auf GTX 1080 (Treiber 582.53).** Median und P99 in ms, jeweils 701 Zoom- oder 3.601 Nachtpaare. Die Werte stammen aus den GPU-Zeitstempeln. Beide Releases laufen pro Paar auf derselben Pose.

| Backend | Pass | Alt Median | Alt P99 | Neu Median | Neu P99 | P99-Budget |
|---|---|---:|---:|---:|---:|---:|
| Vulkan | Nachthimmel | 0,069632 | 0,264192 | 0,066560 | 0,182272 | 0,25 |
| DX12 | Nachthimmel | 0,068608 | 0,942080 | 0,065536 | 0,455680 | 0,25 |
| Vulkan | Galaxie | 0,239616 | 0,526304 | 0,244736 | 0,533376 | 0,60 |
| DX12 | Galaxie | 0,271360 | 0,545792 | 0,244736 | 0,532480 | 0,60 |

Der DX12-Nachthimmel verfehlt das P99-Budget. 99 von 3.601 aktuellen Samples liegen über 0,25 ms, verteilt über die ganze Route; das Maximum beträgt 2,055168 ms bei Frame 2.827. Die Segmentmediane liegen zwischen 0,059 und 0,077 ms. Von den Überschreitungen fallen 52 auf „Neu als Zweites“, 47 auf „Neu als Erstes“. In 15 Posen überschreiten beide Stände die Grenze. Daraus lässt sich die Ursache der Ausreißer noch nicht eindeutig ableiten. [Alle 8.604 Zeitpaare als CSV](pair/l26/) Im regulären 60-Hz-Lauf mit einem einzelnen DX12-Renderer sind alle 3.601 Posen gefahren (Exitcode 0). 3.468 GPU-Zeitstempel liefern Median 0,066560 und P99 0,657408 ms. 133 fehlende Zeitstempel machen `p99_all` unbestimmt. Das Überschreiten ist auch ohne Gerätewechsel sichtbar. [Ergänzender DX12-Nachtbericht, außerhalb der Vulkan-Abnahme](e4-night-dx12-himmel.json) Ein zusätzlicher Versuch fasste auf DX12 dieselben sichtbaren Sternbereiche in einen indirekten Zeichenaufruf zusammen. In 3.601 vollständigen Paaren lagen Median/P99 bei 0,066560/0,402432 ms, die Referenz desselben Laufs bei 0,068608/1,875968 ms. Das P99 blieb über 0,25 ms, der Median des Versuches lag über dem des direkten Pfades. Die indirekte Variante wurde verworfen.

**Prüfstand.** Die Release-Suiten U1–U6 bestehen auf diesem Stand mit 13 / 5 / 2 / 13 / 3 / 19 Tests, alle Teilbefehle Exitcode 0. Die 19 U6-Tests schließen den bisherigen Katalogdigest und den neuen Poltexel ein. Workspace-Clippy mit `--all-targets -- -D warnings` und der Release-Build von `cp-app` liefen offline mit Exitcode 0. Die vollständige Vulkan-Schwenksonde endete mit 0; das bezeichnet die erfolgreiche Messung. Die gemessenen Abweichungen halten U16 rot. Der vollständige Workspace-Lauf über `check.ps1` auf Vulkan bestand mit Exitcode 0 (Formatierung, Clippy, 1.616 bestandene Tests und die bisherigen 23 standardmäßig ignorierten Tests). Die Gate-Suiten U7, U8, U9, U10, U23 und U24 bestehen mit 19 / 12 / 2 / 1 / 5 / 1 Tests. Sämtliche Teilbefehle melden Exitcode 0. Der separate vollständige Lauf von `cp-render` auf DX12 bestand mit Exitcode 0 (340 bestanden, 6 standardmäßig ignoriert).

## Stand nach Lead-Review, 2.12.

Der Reparaturstand vom 1./2.12. war ein ungeprüfter Zwischenstand. Dieser Abschnitt ordnet die Berichte nach dem Review ein; die Abschnitte darunter sind das Protokoll des Reparaturlaufs und bleiben unverändert. Kein Gate gilt hier als abgenommen.

**Abbruch.** Der Endlauf der Reparatur stoppte am 2.12. um 01:16 am Nutzungslimit, während `e4-transfer` gemessen wurde. Aus diesem Lauf stammen die Testberichte `u1`–`u10`, `u12`, `u14`, `u23` und `u24`, außerdem `naked-eye-catalogue`, `e4-kiesel(-check)` und `e4-thalassa(-check)`. Die übrigen Berichte stammen vom 1.12. (22:20–22:43 Uhr), `e3-acceptance.json` von 00:00 und `u26-tests.json` von 00:08 Uhr. Der eingecheckte `acceptance.json` (00:26) stammte von einer älteren Auswertung als der eingecheckten und enthielt deshalb noch die alte A7-Zeile.

**Nachgemessen in der Lead-Review.** Am 2.12. von 03:19 bis 03:34 Uhr liefen `e4-transfer`, `e4-transfer-check`, `probe-positions` und `inspection-telescope` mit dem Endstand dieser Review neu (Release, Vulkan, GTX 1080, `CP_E4_REUSE_REPORTS=1` mit `CP_E4_REFRESH_REPORTS`, Cache `target/check-cache`). Weil dieser Cache fast leer war, liefen Transfer- und Teleskoproute vorher je einmal zum Aufwärmen; diese beiden Berichte wurden verworfen. `probe-holes` entstand dabei neu aus den Prüfläufen. Danach schrieb `CP_E4_EVALUATE_REPORTS=1` den `acceptance.json` ohne GPU aus allen vorliegenden Einzelberichten neu: Exitcode 1, 18 von 26 Gates bestanden (vorher 16).
- U12: Pose 6 (Heimat, Tick 216.000) weicht mit der tatsächlich verwendeten Halton-Verschiebung um 0,823 px ab, mit dem unverschobenen Raster weiterhin um 1,022 px (Grenze 1 px). Alle acht Posen und alle zwölf Planetenpunkte bestehen, U12 ist grün.
- U20: Auf der Okularachse liegen die Stufen bei 5/4/1 (3,5°/2°/0,25°), auf dem Strahl zum Körperzentrum bei 5/4/5. Beim 0,25°-Okular liegt die Achse 1,26° neben dem Körperzentrum. U20 ist grün. Beide Ergebnisse beruhen auf den in der Reparatur geänderten Messverfahren (Halton-Verschiebung bzw. Okularachse); bestätigen muss sie der Lead.
- U18: `e_eye` maximal 0,999994 (vorher 2,123), Framezeit P99/Max 6,62/8,14 ms, 0 magentafarbene Pixel, 0 Walk-Abweichungen, Übergabe bei Tick 245.390 ohne Sprung. 96 eingeschlossene Pixel in 410 Tiefenprüfungen halten U18 rot.
- U11 wird mit der eingecheckten Auswertung grün. Die verschachtelten L15-Paare bestehen: A5 mit 0,499/0,502 und 0,429/0,174 ms Verspätung, A7 mit 0,1817/0,1734 und 0,1786/0,1766 ms. Diese Paare liegen nur unter `target/u11-baseline/a-gates/paired/{descent,flight-hiz}/paired.json`, die Zahlen auch in PAARVERGLEICH.md. U11 prüft außerdem nur noch den getrennten E2/E3-Renderer `new_legacy`, nicht „alle Hooks vorhanden und inaktiv“ (Vorschlag L23). Grün gilt deshalb erst nach der Entscheidung des Leads.

**Weiterhin veraltet.** Die übrigen Berichte stammen aus Läufen vor dieser Review. Von ihren Änderungen betroffen sind insbesondere:
- `probe-shimmer.json` und `e4-night.json`: Nachtroute und Zenitprobe folgen wieder §8.3, die Route startet zu einem anderen Termin.
- bildbasierte Messungen im All, im Orbit, auf Kiesel und in der Karte, weil die Belichtung jetzt das ganze 16:9-Bild misst: `e4-kiesel(-check)`, `e4-thalassa(-check)`, `e4-zoom`, `e4-eclipse`, `probe-switch` und `inspection-zoom`.
- `u26-tests.json` (00:08 Uhr). `check.ps1` lief am Ende der Review erneut (Exitcode 0, 1.614 Tests bestanden, 23 ignoriert wie zuvor; Protokoll `target/check-after-fix.log`), der Bericht wurde aber nicht neu geschrieben.

**Durch das Review wieder ehrlich rot: U16.**
- Schwenk: Das Gate bewertet wieder die 5×5-Summe im Bild der Aufnahme, wie §9 es verlangt. Im vorliegenden Bericht sind das 8,684 % bei erlaubten 2 %. Der isolierte lineare Sternwert (1,748 %) erscheint nur noch als Diagnose. Ob er gelten darf, entscheidet der Lead (Vorschlag L25).
- Nacht: Die Nachtroute startet wieder nach §8.3 (Sonne unter −20°, Kiesel unter dem Horizont), Planeten dürfen über dem Horizont stehen. Die Zenitprobe nimmt den ersten Durchgang durch −20° mit Kiesel unter dem Horizont, die Planetenpunkte stammen wieder aus der Nacht der Route. Die planetenfreie Probe läuft als nicht bewertete Zusatzmessung mit. `probe-shimmer.json` ist noch unter den eingeengten Bedingungen gemessen, sein Zenitwert 1,947 × 10⁻⁹ gilt nicht für die wiederhergestellte Nacht. Mit Glacia über dem Horizont lag der Zenit zuletzt bei 5,925 × 10⁻⁷, rund 60-fach über der Grenze (Optionen in L25).

**Grün, aber nicht als bestanden zu werten: U14.** Die Mondfinsternis-Probe misst seit der Reparatur bei vollständiger Bedeckung (3.005 s, 0,20 %) statt beim Eintritt (2.975 s, 24,57 %). Dafür gibt es noch keinen L-Vorschlag.

**Belichtung.** Die Laufzeit verwendet bereits das nur vorgeschlagene Belichtungsmodell L16. Alle bildbasierten Messungen hängen davon ab. Die Review hat sein Messfeld für Auge und Karte von einem Kegel mit dem halben vertikalen Bildwinkel auf das ganze 16:9-Bild erweitert; das runde Okular behält den Kegel. Laut Review fielen vorher beleuchtete Körper am linken und rechten Bildrand aus der Messung und konnten im All weiß überstrahlen.

**Weitere Korrekturen der Review.** Die Vorausschau des Streamers rechnet auch interaktiv in Wanduhrzeit: eigene Bewegung ×1, Bewegung des tragenden Bezugssystems × Zeitraffer, bei Pause 0. Skriptierte Routen behalten die Abspielrate. Die Showcase-Aufnahmen 26/27 zeigen wieder die echte Teleskoproute (2°, ohne eigenen Termin und ohne Terminatorpunkt). Die L15-Regel wertet eine fehlgeschlagene Assertion nur noch als gleich, wenn beide Operanden ausgegeben werden. `pair/run.ps1` überschreibt kein vorhandenes `paired.json` mehr. Neue Tests: beide Renderer zeichnen auf Vulkan und DX12 byte-identische Bilder, die Legacy-Shaderbibliothek validiert. L23–L25 stehen als Vorschläge in UNIVERSUM.md §14.

**Offen für Samstag.**
1. Katalog v2 zählt das Sternlicht zwischen 50 und 150 pc doppelt: einmal als Einzelsterne, einmal im diffusen Panorama, das weiter ab 50 pc integriert wird. Nicht behoben. Vorschlag des Reviews: das Panorama ab demselben Radius von 150 pc backen, `GALAXY_BAKE_VERSION` auf 2 erhöhen, den schwachen Rest (V > 6,5) zwischen 50 und 150 pc ergänzen und neben dem L7-Digest testen.
2. `probe shimmer` und `e4-night` unter der wiederhergestellten Nacht neu messen, danach L25 mit den Zahlen ergänzen.
3. Lead-Entscheidungen L16–L25 sowie der U14-Messzeitpunkt.
4. U11: Vergleich beider Renderer an E2/E3-Showcase-Kameras, ein U11-Lauf auf DX12 gegen DX12-Referenzen aus `d4f65059`, A9 (`voxel_streaming.rs`) und A18 (`voxel_bench.rs`) auf `new_legacy` umstellen, danach den U11-Methodentext anpassen.
5. DX12: Die Bibliothekstests von cp-render beenden sich mit `CP_BACKEND=dx12` bei paralleler Ausführung mit Exitcode 2173, reproduziert zweimal. Seriell (`--test-threads=1`) bestehen alle 253. Die Integrationstests bestanden parallel. In der Gegenprüfung brach im Gesamtlauf direkt nach dem Abbruch der Bibliothekstests aber auch `render_infrastructure` einmal mit Exitcode 2173 ab; einzeln bestand es danach dreimal parallel und einmal seriell. Die Bibliothekstests von `539a7985` brechen auf DX12 parallel mit demselben Exitcode ab; die Ursache liegt also vor der Reparatur und ist noch offen.
6. HDR-Klemmung im Universumspfad prüfen (Hinweis aus dem Review, nicht nachgemessen).
7. Die übrigen veralteten Berichte (siehe oben) in einem vollständigen Lauf neu messen, dann `acceptance.json` neu schreiben.

## Paket Karte, 5.12.: U19, Showcase 18, L23-Nacharbeiten

Arbeitskopie des Karten-Pakets auf `6eaa4dc8`, Release, Vulkan bzw. DX12, GTX 1080, Treiber 582.53. Parallel liefen Builds und GPU-Arbeit anderer Pakete; alle Zeitwerte sind vorläufig. Bildmessungen sind deterministisch und davon unberührt. Arbeitsdateien liegen unter `engine/target/karte/`, `engine/target/u11-baseline-dx12/` und `engine/target/u11-head-dx12/`.

### U19 · Bildänderung nach Reprojektion (L20, L27)

**Verfahren.** Die Bildprüfung der Zoomroute steht jetzt in `measure/map_checks.rs` (`zoom`, aufgerufen über `instruments::zoom`). Jeder der 3.901 Frames liest zusätzlich seinen Tiefenpuffer zurück und wird mit dem vorherigen verglichen. Nach L27 stehen drei Werte im Bericht, bewertet wird nur der letzte:
- **Roh, berichtet:** wie bisher ein Kanal um mehr als 48 Codes geändert, am selben Pixel, über alle Pixel. Schlüssel `over_limit_share`, in `acceptance.json` als Diagnose.
- **Nur Tiefenpuffer, berichtet:** dieselbe Reprojektion wie beim Residuum, aber jedes Pixel ohne Geometrie bleibt im Unendlichen in Systemachsen; die Entfernungen von Inhalt ohne Tiefe und der Körperrand (unten) entfallen. Schlüssel `depth_buffer_residual_over_limit_share`, in `acceptance.json` als Diagnose. Gezählt wird im selben Durchgang wie das Residuum, und zwar vor dem Versuch mit diesen Entfernungen.
- **Residuum mit Szenentiefe, bewertet:** Jedes Pixel wird mit den tatsächlich dargestellten Kameras beider Frames und seiner Szenentiefe (L27) in den vorherigen Frame reprojiziert. Geometrie ruht dabei im Renderframe, Pixel ohne Tiefe liegen zunächst im Unendlichen in Systemachsen. Gezählt wird ein Pixel, wenn ein Kanal mehr als 48 Codes außerhalb des Wertebereichs der vorherigen Pixel um die reprojizierte Stelle liegt (bilineare Umgebung, Pixel mit weniger als 1/64 Gewicht zählen nicht). Grundmenge sind die in beiden Frames sichtbaren Pixel. Ein Frame ist über der Grenze, wenn mehr als 1 % davon zählen; das Gate verlangt das in höchstens 1 % der Frames (`residual_over_limit_share` ≤ 0,01). Die Zahlen des §9 bleiben unverändert.
- **Disokklusion, getrennt berichtet:** außerhalb des vorherigen Bildes, oder im vorherigen Frame hinter näherer Geometrie, die sich seither wegbewegt hat und dort, wo sie hingehört, noch gezeichnet ist. Verschwindet die verdeckende Geometrie stattdessen, wird das Pixel verglichen.
- **Inhalt ohne Tiefe:** Kartenlinien, Marken, Beschriftungen, Sonne und Katalogsterne schreiben keine Tiefe. Erklärt das Unendliche ein solches Pixel nicht, prüft die Messung zusätzlich die Entfernung, in der der Frame dort solchen Inhalt zeichnet (aus `MapView::overlays`, den Beschriftungsfeldern von `placed_labels`, der Sonnenposition und dem Katalog wie in `sky_data.rs`), und die nächste Geometrie im Umkreis von 24 px (Luftleuchten am Rand eines Körpers). Hintergrund, auf dem der vorherige Frame solchen Inhalt zeichnete, der inzwischen weitergezogen und dort wieder gezeichnet ist, zählt als Disokklusion (`vacated`). Verschwundener Inhalt bleibt Residuum.

Sechs Einheitstests ohne GPU sichern das Verfahren: Die L20-Rückfahrt um 10^(21/1800) über eine feste Schachbretttextur ändert 24,8 % der Pixel roh und 0 im Residuum; der Vergleich gegen den bilinearen Wert allein meldet dort 27,8 % der verglichenen Pixel. Ein Farbsprung an Ort und Stelle zählt vollständig. Freigelegter Hintergrund hinter einem seitlich ziehenden Körper ist Disokklusion, ein verschwindender Körper bleibt Residuum, auch während die Kamera fährt. Für Inhalt ohne Tiefe gilt dasselbe; der dabei mitgezählte Wert nur mit Tiefenpuffer gleicht dem Vergleich ganz ohne diese Entfernungen. Der sechste prüft, dass der Bericht die drei Werte getrennt zählt (Frames über der Grenze, größter Anteil und schlechtester Frame je Wert, `worst_frames`). Ein Test der Auswertung belegt, dass nur das Residuum mit Szenentiefe bewertet wird und Rohwert und Tiefenpuffer-Residuum als Diagnose erscheinen.

**Ergebnis.** Der Rohwert bleibt bei 1.324 von 3.901 Frames (33,940 %), Spitze 25,044 % der Pixel. Byte-gleich mit dem eingecheckten Bericht sind die Bilder damit nicht belegt: Dieser stammt aus der Reparaturrunde vor den Korrekturen der Lead-Review (oben als veraltet geführt); sein größter Frame hat 519.323 statt jetzt 519.321 geänderte Pixel, die Spitzen ab 2 km, 20 km und 200 km weichen um 15, 18 und 1 Pixel ab. Die Läufe dieses Pakets (`target/karte/inspection-zoom-{a,b,c}.json`) haben untereinander gleiche Rohwerte; ein Kontrolllauf der Verifikation mit dem Endstand ergab einen byte-gleichen `inspection-zoom.json`. Nur mit dem Tiefenpuffer liegen 392 Frames über der Grenze (10,049 %): 33 bei 2×10⁴–2×10⁵ m (Luftleuchten am Rand Heimats, Beschriftung und Linien), 160 bei 2×10⁶–2×10⁸ m (Bahnlinien, SOI-Ringe, Marken und Beschriftungen beim Fokuswechsel zum System) und 199 bei 2×10¹⁷–2×10¹⁹ m (Katalogsterne mit Parallaxe). Alles davon ist bewegter Inhalt ohne Tiefe, keine Unstetigkeit.

**Nachmessung nach L27** (5.12., 13:19–13:23 Uhr, Release-Binary dieses Stands, Vulkan, `CP_E4_REUSE_REPORTS=1` mit `CP_E4_REFRESH_REPORTS=inspection-zoom`, Protokoll `target/karte-l27/run.log`): Alle bisherigen Werte von `inspection-zoom.json` sind bitgleich geblieben. Neu sind das Residuum nur mit Tiefenpuffer, gesamt und je Dekade, und der schlechteste Frame je Wert (`worst_frames`). Der Tiefenpuffer-Wert gleicht dem Zwischenstand `target/karte/inspection-zoom-a.json` in der Zahl der Frames über der Grenze, gesamt und je Dekade, und im größten Anteil eines Frames. Nur die Spitzen der beiden ersten Dekaden weichen um weniger als 0,0001 Prozentpunkte ab, weil der Zwischenstand die in beiden Frames sichtbaren Pixel noch etwas anders abgrenzte (außerhalb des vorherigen Bildes höchstens 8,876 % statt 8,755 %).

| Kennzahl, 3.901 Frames | roh (berichtet) | nur Tiefenpuffer (berichtet) | Residuum mit Szenentiefe (bewertet) |
|---|---:|---:|---:|
| Frames über 1 % | 1.324 (33,940 %) | 392 (10,049 %) | 0 (0 %) |
| größter Anteil eines Frames | 25,044 % | 2,427 % | 0,298 % |
| schlechtester Frame, D | 3.884, 3,07 m | 3.307, 1,66×10⁷ m | 346, 21,8 km |
| Frames über 1 % beim Vergleich gegen den bilinearen Wert | – | – | 0 |

| Entfernung D | Frames | roh über 1 % | Spitze roh | nur Tiefenpuffer über 1 % | Spitze nur Tiefenpuffer | Residuum Spitze | Disokklusion Spitze |
|---|---:|---:|---:|---:|---:|---:|---:|
| 2–20 m | 172 | 170 | 25,044 % | 0 | 0,557 % | 0,259 % | 9,350 % |
| 20–200 m | 172 | 172 | 6,720 % | 0 | 0,168 % | 0,168 % | 5,499 % |
| 200 m–2 km | 172 | 172 | 5,176 % | 0 | 0,097 % | 0,097 % | 5,251 % |
| 2–20 km | 170 | 170 | 13,557 % | 0 | 0,756 % | 0,096 % | 5,329 % |
| 20–200 km | 172 | 166 | 13,174 % | 33 | 1,970 % | 0,298 % | 4,045 % |
| 200 km–2.000 km | 172 | 22 | 1,236 % | 0 | 0,709 % | 0,093 % | 1,522 % |
| 2×10⁶–2×10⁷ m | 172 | 172 | 2,427 % | 79 | 2,427 % | 0,063 % | 6,570 % |
| 2×10⁷–2×10⁸ m | 170 | 81 | 2,411 % | 81 | 2,411 % | 0,045 % | 1,179 % |
| 2×10¹⁷–2×10¹⁸ m | 170 | 110 | 1,919 % | 110 | 1,919 % | 0,093 % | 0,697 % |
| 2×10¹⁸–2×10¹⁹ m | 172 | 89 | 2,241 % | 89 | 2,241 % | 0,118 % | 0,879 % |
| übrige Dekaden | 2.187 | 0 | ≤ 0,621 % | 0 | ≤ 0,621 % | ≤ 0,02 % | ≤ 0,05 % |

Disokklusionen: höchstens 9,350 % eines Frames (außerhalb des vorherigen Bildes 8,755 %, beim Drehen der Kamera auf den ersten Metern; hinter Geometrie 1,593 %; geräumter Hintergrund 1,196 %), im Mittel 0,726 %. Mindestens 90,65 % jedes Frames sind in beiden Frames sichtbar. Über die ganze Fahrt erklärt die Entfernung gezeichneten Inhalts ohne Tiefe 13.487.029 Pixel (Ø 3.457 je Frame), der Körperrand 1.639.590 (Ø 420). 1.165.856 Pixel lagen im vorherigen Frame hinter näherer Geometrie, die sie weiter bedecken müsste, und wurden verglichen. Die sieben Kontrollpunkte, die Bahnlinien (0,012 und 0,092 px) und der Heimatmarker (0,014 px bei 1 kpc, 0,019 px bei 30 kpc) sind unverändert; 0 nichtendliche Pixel. Der Lead hat mit L27 entschieden: Die beobachtete Tiefe von L20 ist die Szenentiefe, also der Tiefenpuffer, wo Geometrie ihn schrieb, sonst die bekannte Entfernung des gezeichneten Elements und für Luftleuchten die Tiefe der nächsten Körpergeometrie im Umkreis von 24 px; Inhalt unbekannter Tiefe zählt im Unendlichen. Damit ist der Teil „Bildänderung" von U19 grün; das Gate als Ganzes bewertet zusätzlich den Zeitbericht `e4-zoom.json`. Der Methodentext von U19 in §9 ist an L27 angeglichen. `inspection-zoom.json` und `acceptance.json` führen das Residuum nur mit Tiefenpuffer (392 Frames, 10,049 %) als nicht bewertete Diagnose neben dem Rohwert.

**Abnahmebericht.** Danach hat `CP_E4_EVALUATE_REPORTS=1` den `acceptance.json` ohne GPU aus den Einzelberichten neu geschrieben: Exitcode 1, 18 von 26 Gates bestanden, byte-gleich mit der Auswertung am Ende der Nachmessung. Gegenüber dem bisher eingecheckten Bericht (Auswertung der Lead-Review vom 2.12.) ändern sich nur zwei Gates. U19 wird grün: bewertet ist `residual_over_limit_share` = 0 (Grenze 0,01), als Diagnosen stehen daneben der Rohwert 0,3394, das Residuum nur mit Tiefenpuffer 0,1005 und die größte Disokklusion 0,0935. U11 fällt auf „not_measurable“, weil die L15-Referenz `target/u11-baseline/a-gates/` (`acceptance.json`, `external.json` und die verschachtelten Paare unter `paired/`) in keinem Checkout dieses Rechners mehr vorliegt; `measurement_errors` nennt die fehlenden Dateien. An den U11-Messungen selbst ändert sich nichts. Bis die Referenz nach der Anleitung im Abschnitt zur Erstmessung auf `539a7985` neu erzeugt ist, lässt sich U11 nicht auswerten. Schon der Auswertungslauf vom Vormittag (`target/karte/acceptance-run-c.json`) meldete U11 aus demselben Grund als nicht messbar; eingecheckt blieb damals der ältere Bericht.

Die auf der Fahrt verbleibenden Darstellungswechsel der Karte (Bahnlinien und SOI-Ringe erscheinen und verschwinden an ihren Pixelgrenzen ohne Überblendung, Einzelmarken weichen bei 10¹² m der Systemmarke) bleiben jeweils weit unter 1 % der Pixel. §7.2 verlangt Überblendung; das ist ein Punkt für die Beauty-Runde, kein Gate-Befund. Bericht: [inspection-zoom.json](inspection-zoom.json); die Klassenbilder schreibt `CP_E4_ZOOM_DUMP=<Verzeichnis>` für jeden Frame über der Grenze.

### U19 · Langsamster Frame der Zoomroute

| Lauf | Frame P50/P99/Max, ms | Frames > 20 ms | Ursache der Spitze |
|---|---:|---:|---|
| eingecheckt (`e4-zoom.json`) | 1,39 / 10,70 / 10,99 | 0 | GPU, Lichtpass 9,29 ms bei D ≈ 0,5–2 km |
| heute 1, unter Last | 2,22 / 22,87 / 39,11 | 77 | GPU-Konkurrenz: Lichtpass bis 24,20 ms, G-Buffer bis 14,31 ms, Framebeginn bis 747,7 ms verspätet |
| heute 2, unter Last | 2,44 / 11,51 / 35,30 | 10 | CPU-Verdrängung: Selektion 33,5 ms und Himmels-/Kartenabschnitt 25,2 ms im selben Frame bei D ≈ 10¹⁰ m |

Ohne CPU-Verdrängung liegen die langsamsten Fenster nahe am Boden (D ≈ 50 m–15 km, Hin- und Rückweg), wo Gelände das Bild füllt und der Lichtpass die Framezeit bestimmt. Die Spitze von Lauf 2 bei D ≈ 10¹⁰ m fällt mit 33,5 ms Selektion zusammen, also mit Verdrängung des Frame-Threads. Der CPU-Abschnitt mit Himmelsdaten, Kartenbeschriftung und Kartenlinien (`universe.cpu_us.sky_data`) liegt im P99 bei 0,209 / 0,213 / 0,262 ms. Die 23-ms-Spitze früherer Läufe ließ sich nicht als feste Stelle reproduzieren; die Spitzen von heute wandern mit der Last. Keine Ursache liegt im Kartencode, deshalb gibt es dort keine Änderung. Bindend misst erst die ruhende Maschine.

### U11 auf DX12 (L23)

Referenz: `git archive d4f65059 engine` nach `target/u11-baseline-dx12/` (eigenes `CARGO_TARGET_DIR` und eigener Cache), Release-Build in 2 min 44 s, dann die 31 E2/E3-Showcases mit `CP_BACKEND=dx12` und den Größen des Vulkan-Laufs (E2 1920 × 1080, E3 1280 × 720). HEAD: dieselben 31 Aufnahmen mit dem unveränderten Release-Binary von `6eaa4dc8` (`target/u11-head-dx12/cpe.exe`, Legacy-Renderer). Beide Seiten: Draw-Pfad B, FXC, 16 Pipelines.

- **E2:** 11 von 11 PNG byte-identisch.
- **E3:** 10 von 20 byte-identisch (03, 05, 07–12, 16, 17). Die übrigen zehn weichen nur auf Wasserflächen in einzelnen Pixeln um 1–2 Codes ab: 00 52 px, 01 34 px, 04 112 px, 06 11 px, 13 6 px, 15 375 px, 18 16 px, 19 25 px (alle ≤ 0,05 %, max. 1 Code), **02 9.645 px (1,0465 %, max. 2 Codes) und 14 2.540 px (0,2756 %, max. 2 Codes)**.
- Wiederholung von 00, 02 und 14 je zweimal auf beiden Seiten: jeweils byte-identisch. Die Abweichung ist deterministisch, keine Laufstreuung.
- Der Gate-Test `universe_legacy_images::u11_inactive_showcases` (Release, `CP_BACKEND=dx12`, `E2_REFERENCE`/`E3_REFERENCE` auf die DX12-Referenzen) mit dem Arbeitsstand dieses Pakets meldet dieselben Zahlen je Bild und scheitert an `cube-2` und `cube-14` (Exitcode 101, 370 s). Seine 31 Bilder sind byte-identisch mit denen des unveränderten HEAD-Binarys.

**U11 auf DX12 ist damit rot:** 29 von 31 Bildern innerhalb der U11-Grenzen, 02 und 14 überschreiten 0,05 % abweichender Pixel. Auf Vulkan bleiben alle 31 byte-identisch. Die Abweichung liegt ausschließlich auf der Wasseroberfläche; vermutlich übersetzt FXC den seit `d4f65059` geänderten Lichtpfad (`lighting.wgsl`) der Legacy-Bibliothek anders. Das ist nicht weiter eingegrenzt. Ein Eingriff gehört in `cp-render` (Shader), nicht in dieses Paket. Differenzbilder: `target/u11-head-dx12/diff-02-cube.png`, `diff-14-cube.png`.

### L23 · A9 und A18 auf `new_legacy`

`cp-render/tests/voxel_streaming.rs`: Die E2-Look-Prüfung (A18) baut `look_renderer` mit `VoxelRenderer::new_legacy`, die drei Fade-Tests von A9 über `legacy_grey`. Die übrigen Tests der Datei behalten `new`; die Pipeline- und Speicherprüfungen gelten dem Renderer mit Hooks. `cp-render/tests/voxel_bench.rs`: `calibration_bench` (A18) baut `new_legacy`.

- `voxel_streaming`: 13 von 13 bestanden auf Vulkan und auf DX12. Die vier E2-Look-Bilder stimmen auf dem festgelegten Adapter weiter mit den E2-Hashes überein.
- Kalibrierung (Vulkan, 16 Pipelines): 1,0 M Dreiecke mit 5.000 Draws 0,779 ms G-Buffer und 0,0367 ms Culling, mit 20.000 Draws 0,894 und 0,0517 ms (Grenzen 2,0 und 0,1 ms). Zum Vergleich aus der Reparaturrunde, nicht verschachtelt: mit `new` 0,927/0,0364 und 1,062/0,0518 ms, `d4f65059` 0,767/0,0362 und 0,886/0,0520 ms.

### Showcase 18 (L21)

Kamera 18 steht weiter am physischen Mittelpunkt der Thalassa-Route (12,20 s) und blickt jetzt ausdrücklich quer zur Flugachse: Heimat liegt links außerhalb, Thalassa rechts außerhalb des Bildes. Die Richtung ist die zum galaktischen Zentrum nächstgelegene Querrichtung, bei der Sonne und alle Körper mehr als 60° von der Bildachse entfernt bleiben. So fällt kein Körper ins Bild oder in den Belichtungsmesser. Das Bild zeigt ein dichtes Sternfeld, rechts das Band und den Rand des Zentrums. Abflug und Ziel zeigt die Systemkarte (21). Die Zeile 18 in §8.5 beschreibt jetzt diese Ansicht (L21) statt „sun, Heimat–Kiesel pair, target".

**Prüfungen.** `check.ps1` endet mit Exitcode 0: 62 Testbinaries, 1.619 bestanden, 0 fehlgeschlagen, 23 ignoriert (`target/check-final.log`). cp-render mit `CP_BACKEND=dx12`: Bibliothekstests seriell 253 bestanden (2 ignoriert), Integrationstests 76 bestanden (4 ignoriert), Doku-Tests 11 bestanden.

**Prüfungen nach L27.** `cargo fmt -p cp-app`, `cargo clippy --offline -p cp-app --all-targets -- -D warnings` und `cargo test --offline -p cp-app` enden mit 0 (Bibliothek 182 bestanden, 1 ignoriert). Der erste `check.ps1`-Lauf endete mit 101 an `cp-stream` `edits::edit_groups_keep_the_resident_cap`, einem Test ohne Bezug zu diesem Paket. Dort fügte die Höhlengruppe neben 121 residenten Chunks nur 18 ein und musste deshalb nicht auf die Grenze von 150 warten, also traf die Voraussetzung des Tests nicht zu. Einzeln bestand der Test danach dreimal (118 resident, 36 eingefügt); der Ablauf im Echtzeitmodus hängt offenbar von der Last durch die parallel laufenden Tests ab. Der zweite vollständige Lauf endet mit Exitcode 0: 62 Testbinaries, 1.622 bestanden, 0 fehlgeschlagen, 23 ignoriert (`target/karte-l27/check-2.log`).

## Paket Gelände · U17, U18, L19 und L22 (5.12.)

Stand `6eaa4dc8` plus Arbeitskopie des Gelände-Pakets, Release, Vulkan, GTX 1080, Cache `target/cache`. Auf der Maschine liefen gleichzeitig drei weitere Builds; Zeiten sind deshalb vorläufig. Die Einzelberichte liegen unter `target/terrain/` und sind nicht eingecheckt. Die Berichte unter `docs/bench/e4/` sind unverändert und für U17/U18 damit veraltet. **U17 (Kiesel) und U18 bleiben rot.**

### L19 · Messung

`--check` meldet weiter die Rohzahl `checks.enclosed_pixels` und dazu `crack_pixels`, `aperture_pixels`, `crack_pixels_in_shown_data`, `crack_pixels_lod_only` und bis zu 240 `crack_samples` (Pixel, Körper, Entfernung, Level-0-Zelle, gezeichneter Chunk). Für jedes eingeschlossene Pixel, das nicht durch Cutout-Geometrie führt, wird der Strahl dieses Pixels mit der Halton-Verschiebung des geprüften Frames gegen die Level-0-Belegung aller gezeichneten Körper verfolgt (`measure/holes.rs`: Octree-Abstieg mit `subtree_empty`, in Level-0-Chunks `VoxelSnapshot::raycast`). Trifft der Strahl, ist das Pixel ein Riss, sonst eine Öffnung. Ein Pixel, das in einem der bis zu 16 Schwellenbilder trifft, zählt als Riss. Das Vorzeichen der Verschiebung ist an nahen Silhouetten gegengeprüft: In 14 Bildern stimmen an nahen Oberkanten mit `+y` 3.501 bzw. 3.427 Pixelurteile mit dem Tiefenbild überein (x-Vorzeichen `+` bzw. `−`), mit `−y` 3.048 bzw. 3.076.

Zusätzlich, nicht bewertet: Derselbe Strahl wird gegen die Voxeldaten genau der Chunks verfolgt, die das Schwellenbild zeigt, auf deren eigener Stufe (`crack_pixels_in_shown_data`). Das Absenken zu hoher Meere im Vertex-Shader (`gbuffer.wgsl:353-392`) ist nachgebildet. Ein Treffer dort hieße: Die gezeichnete Stufe enthält die Geometrie, das Bild aber nicht (Naht, Residenz, Culling, Tiefe). Kein Treffer heißt: Level 0 und die gezeichnete Stufe unterscheiden sich.

| Route (`--check`) | Tiefenbilder | eingeschlossen (roh) | Risse (L19, bewertet) | Öffnungen | davon in gezeichneten Daten | nur LOD-Unterschied | magenta |
|---|---:|---:|---:|---:|---:|---:|---:|
| `kiesel` | 176 | 33 | 28 | 5 | 0 | 28 | 0 |
| `thalassa` | 232 | 0 | 0 | 0 | 0 | 0 | 0 |
| `transfer` | 410 | 96 | 75 | 21 | 0 | 75 | 0 |

Vier Kiesel- und drei Transferläufe lieferten dieselben Zahlen für eingeschlossene Pixel, Risse und Öffnungen. Die Spalte „davon in gezeichneten Daten“ stammt aus dem Endstand von `holes.rs`; frühere Fassungen dieser Zusatzprüfung meldeten 4 (Kiesel) bzw. 5 (Transfer). Diese Treffer lagen in Meeren der Stufe 5, die der Shader auf den Meeresspiegel absenkt, bzw. in einem Kindchunk einer laufenden Teilung, den das betreffende Schwellenbild nicht zeigt. Zwei Läufe desselben Endstands sind im Abschnitt `checks` byte-gleich. Die frühere Handauswertung (24/9 und 68/28) rechnete ohne Halton-Verschiebung. `evaluate.rs:158` bewertet weiterhin `checks.enclosed_pixels`; die Datei gehört nicht zu diesem Paket. Für L19 muss dort `checks.crack_pixels` bewertet und `checks.enclosed_pixels` nur berichtet werden.

### Ursache der Risse

Kein Riss ist eine Naht, ein fehlender Chunk, ein Culling- oder Tiefenfehler: In allen 91 aufgezeichneten Fällen ist der Chunk über der getroffenen Zelle resident und nicht verborgen (fünf davon, Transfer bei t = 172,5 s, sind Kinder einer laufenden Teilung, die die Schwelle ihres Bildes dem Elternchunk überlassen), die Invariantenprüfung besteht in jedem Frame, und bei allen 103 Rissen bleibt der Strahl in den Voxeldaten der gezeichneten Stufe frei. Gegenprobe der Verifikation (5.12.): Derselbe Test findet auf gezeichneter Geometrie die Fläche, auf `kiesel` bei 2.764 von 2.764 Stichproben, auf `transfer` bei 8.318 von 8.319, jeweils innerhalb von max(64 m, 5 %) der Entfernung aus dem Tiefenbild. Die Risse sind Unterschiede zwischen Level 0 und der groben Stufe an einer Horizont- oder Randlinie.

- **Kieselflug:** alle 28 Risse in den ersten 15 s über Heimat (t = 5,5–14,5 s, Kamera 6–950 m über Grund), 27 auf Stufe 6 in 16,1–25,5 km, einer auf Stufe 5 in 7,6 km. 24 der 28 Level-0-Treffer liegen 0–21 m über dem Meeresspiegel (Gitterhöhe 21.844–21.866, Meeresspiegel 21.845). Der Generator füllt eine grobe Zelle nach ihrem Mittelpunkt; das Meer der Stufe 6 steht deshalb 21 m zu tief (Kommentar in `gbuffer.wgsl:353-368`: +3, −5, +11, −21, +43 m auf den Stufen 3 bis 7; der Shader senkt nur die zu hohen Stufen ab und nennt den Rest eine offene Grenze). Flaches Land bis 11 m über dem Meer bleibt auf Stufe 6 aus demselben Grund leer, höheres dann, wenn es schmaler ist als der Abstand der 64-m-Spalten. 21 m sind in 20 km Entfernung 1 px. Ein flacher Strahl, der auf Level 0 das Meer oder die flache Küste trifft, läuft über die zu tiefe Fläche der Stufe 6 hinweg bis über die Würfelkante und zeigt Himmel. Wo Inseln oder die Küste dieses Pixel seitlich und oben schließen, zählt es als eingeschlossen.
- **Transfer:** 33 der 63 aufgezeichneten Risse (t = 116–187,5 s) liegen auf Kiesel in 6,9–10,1 km (Stufen 4 und 5), 30 auf Heimat in 102,8–139,3 km (Stufen 8 und 9). Auf Kiesel liegen 30 der 33 Level-0-Treffer 4–9 m über der Bezugsfläche (Gitterhöhe 2.754–2.759 bei Halbkante 2.750); die Zelle der Stufe 4 reicht von 2.752 bis 2.768 und bleibt leer, weil ihr Mittelpunkt 2.760 über dem Gelände liegt. Die Ebene steht also bis zu 8 m zu tief, in 7,5 km Entfernung 1 px.
- Die Abweichung liegt innerhalb der Vertragsgrenze von E3 (eine grobe Zelle, `tau_px` 6). Sie stammt aus `cp-worldgen/src/cube/source.rs` und gilt ebenso für E3 (A1 hat dort auf der Referenz 243–359 eingeschlossene Pixel).

**Nicht behoben.** Die Ursache liegt im Generator (cp-worldgen, mit E3 geteilt, nicht in diesem Paket). Eine Korrektur dort ändert E2/E3-Bilder und damit U11. Gegenprobe mit Einstellungen des Streamers (Kieselflug, nur für die Messung, wieder entfernt):

| Einstellung | eingeschlossen | Risse | Öffnungen | resident max. | im Frustum max. | `budget_limited` |
|---|---:|---:|---:|---:|---:|---:|
| Ausgangsstand (Skyline-Radius 20 km, Gain 1,5) | 33 | 28 | 5 | 2.793 | 674 | 0 |
| Skyline-Radius 64 km | 41 | 34 | 7 | 2.793 | 675 | 0 |
| Radius 64 km, Skyline-Gain 3 | 22 | 19 | 3 | 4.382 | 944 | 0,42 % |
| Radius 64 km, Skyline-Gain 6 | 24 | 20 | 4 | 4.404 | 625 | 0,48 % |

Feinere Stufen an der Horizontlinie verkleinern die Zahl, erreichen aber nicht null und kosten bis zu 58 % mehr residente Chunks. cp-stream ist unverändert.

### L22 · Teleskopschnitt

Ursache: Das Teleskop rendert im Bezugssystem des Ziels. Der Renderer prüfte dort die 50-m-Grenze, in Thalassas rotierendem System wandert das ruhende Stativ aber 109 m je Frame. Änderung in `frame.rs:93-111` und `frame.rs:807-827`: Im Teleskopmodus misst `optic_travel` die Verschiebung des optischen Zentrums im Beobachtersystem (dem System des Auges). Liegt sie über der Grenze `max(50 m, 0,1 · Höhe)`, wird die Historie zurückgesetzt und der Schnitt als unangekündigt gezählt. Die Entfernungsprüfung des Renderers ist im Teleskopmodus abgeschaltet (`set_taa_cut_distance(f64::MAX)`); Winkel- und Objektivprüfung sowie die Reprojektion mit der tatsächlichen vorherigen Ansicht bleiben. Der Renderer (cp-render) ist unverändert. Test: `telescope_cut_measures_the_tripod_in_its_observer_frame`.

| Lauf `telescope` (Echtzeit, 4.501 Frames) | unangekündigte Schnitte | angekündigte | Frame P50 / P99 / Max (ms) | GPU P50 / P99 (ms) |
|---|---:|---:|---|---|
| alt 1 | 1.199 | 5 | 2,31 / 91,13 / 205,48 | 2,07 / 4,81 |
| neu 1 | 0 | 5 | 2,04 / 8,65 / 70,90 | 2,00 / 5,15 |
| neu 2 | 0 | 5 | 2,25 / 22,52 / 103,30 | 2,09 / 8,26 |
| alt 2 | 1.199 | 5 | 2,72 / 7,89 / 45,15 | 2,68 / 7,41 |

Die vier Läufe liefen nacheinander in der Reihenfolge alt, neu, neu, alt als getrennte Prozesse desselben Programms (der alte Weg über einen Schalter, der wieder entfernt ist). Die Ausreißer am P99 und Maximum liegen auf der CPU-Seite, treten in beiden Varianten auf und stammen von der Fremdlast; sie sagen nichts über die Änderung. Der eingecheckte Bericht vom 1.12. hatte auf ruhigerer Maschine 2,35 / 6,41 / 12,15 ms. Bindende Zeiten kommen aus der Abnahme. Auf `kiesel`, `thalassa` und `transfer` gibt es weiterhin 0 unangekündigte Schnitte.

### Prüfungen

`check.ps1`: Exitcode 0, 1.617 Tests bestanden, 23 ignoriert (Protokoll `target/check-final.log`). `cargo test -p cp-app` auf Vulkan: Exitcode 0, 198 bestanden. Auf DX12: 197 bestanden, einer schlägt fehl (`bench::acceptance::tests::hiz_route_replays_cull_with_a_continuous_history`: „draw mode a is not supported on this device“). Das ist ein E3-Test in einer unveränderten Datei; auf dem Ausgangsstand wurde er hier nicht gegengeprüft. cp-render ist unverändert, seine GPU-Tests liefen nur innerhalb von `check.ps1` (Vulkan).

### Offen

1. U17 (Kiesel: 28 Risse) und U18 (75 Risse) sind rot. Nötig ist eine Entscheidung des Leads: entweder der Generator setzt Meer und Gelände grober Stufen nie unter Level 0 (cp-worldgen, ändert E3-Bilder), oder L19 bewertet Treffer in den Daten der gezeichneten Stufe (dann 0 auf allen drei Routen, die Level-0-Zahl bliebe als Bericht).
2. `measure/acceptance/evaluate.rs:158` auf `checks.crack_pixels` umstellen (siehe oben).
3. `e4-kiesel-check`, `e4-thalassa-check`, `e4-transfer-check`, `e4-telescope` und `probe-holes` im vollständigen Lauf neu schreiben.

## Reparaturrunde · Bild- und Messkontrollen

| Prüfpunkt | Ursache und Änderung | Kontrollmessung |
|---|---|---|
| U11, E2/E3 | Der feste E2/E3-Einstieg erzeugt einen eigenen Renderer. Die zusätzliche Himmelstextur, das Bewegungsziel, die Lichttabelle und die Mehrkörper-Pipelines werden nur im E4-Einstieg angelegt. | Nach dem Umbau nochmals 11 E2-Bilder bei 1080p und 20 E3-Bilder bei 720p mit der L15-Referenz verglichen. Alle 31 PNG-Dateien byte-identisch, maximale Kanalabweichung 0. Release-Integrationstest Exitcode 0. Beim Start von `flight` meldet der Renderer 16 Pipelines. Der Routenbericht weist über 492 Stichproben genau 284.994.064 GPU-Byte wie `d4f65059` aus. Renderziele 53.913.600 Byte, Objekte 57.984 Byte. |
| U12 und U14 | Nachweis der Planeten im linearen Differenzbild. Eintritt in den Kernschatten und vollständige Bedeckung der acht Mondecken getrennt. | 12/12 statt 10/12 Planetenpositionen. Kiesel erreicht bei 3.005 s 0,2002 % der unverschatteten mittleren Leuchtdichte statt 24,57 % beim Eintritt. |
| U13 | Direktlicht durch Subtraktion zweier identischer unverschobener Pixelraster. Die Schwelle für eine beleuchtete Fläche bezieht sich auf die voll beleuchtete Probe. Die ältere phasenabhängige Schwelle fiel bei 101,25° auf 0,00001755. | Bei 101,25° ergibt dieselbe Aufnahme mit der früheren relativen Schwelle noch 0,3811, mit der festen Schwelle 0,009944 ergibt sie 0,0000, Soll 0. Die größte Abweichung auf Kiesel bleibt 0,3597 bei 11,25°. Die vier Kiesel-Flächenverhältnisse liegen innerhalb 9,23 %, vorher bis 41,65 %. Thalassas beleuchteter Anteil beträgt 0,4861, das gemessene Flächenverhältnis weicht um 18,10 % ab. |
| U15 | Die Sonde liest Gelände und Himmel desselben eingereichten Frames in linearer Leuchtdichte bei fester Belichtung. Die volle Zoomfahrt behält ihre TAA-Historie. Ein Versuch mit der Vorderseite des Körperbounds als Punkttiefe vergrößerte den schlimmsten Einzelschritt. Der Endstand verwendet die vorgeschriebene Tiefe 0,1/d. | Größter Flussfehler für Kiesel/Thalassa/Glacia 87,43/77,94/96,50 %. Größter Schritt 59,38/17,68/56,59 %, vorher 192,07/153,60/289,77 %. Je Körper 300 Messwerte, kein Übergang von null auf positiven Fluss. |
| U16 | L7-Katalog v2. Die Zenitprobe sucht den Durchgang durch −20° Sonnenhöhe, prüft die Sichtbarkeit weiterer Lichtquellen und die Tiefe aller 16 Messpixel. Die Schwenksonde trennt benachbarte Sternquellen in Gruppen mit disjunkten Aperturen und verwendet die projizierte Subpixelposition des Sterns. | Der endgültige Nachthimmel liefert 1.166 bestätigte Sterne, vorher 48. Mittags 0. Bei Tick 4.675.636 und −20,0005° beträgt die lineare Zenitradianz 1,947 × 10⁻⁹. Stillstand maximal 0,001400. Bei 1.151 vollständigen Spuren beträgt die größte relative Streuung im linearen 5×5-Sternsignal 1,748 %. Die 5×5-Summe des vollständigen Darstellungsbildes einschließlich Hintergrund und Nachbarquellen streut maximal um 8,684 %. |
| U17–U19, Kamerageometrie | Stetige Orientierung für den Abflug, inertiale Blickrichtung am SOI-Übergang, zweiteilige Hermite-Landung mit Wegpunkt in zwei Körperradien Höhe. Die Kartenkamera steigt beim Öffnen über die Oberfläche. | 0 von 12.273 Transferposen im Gelände, minimale Bodenfreiheit 50,0 m, größter Winkelschritt 2,237° statt 142,77°. Auf der Zoomroute liegen 0 von 3.901 Posen im Gelände, zuvor 641. |
| Aufnahmeverfahren | Der reguläre Streamschritt ist separat aufrufbar. Die Bewegungspaare und Routenshots nutzen den E3-Shutter mit einem Renderframe je zwei 60-Hz-Streamschritte während der letzten 24 Historienframes. | U23 einschließlich des Vergleichs bei verzögerten Workern besteht auf Vulkan. Die Autorenpose bleibt am letzten Schritt exakt erhalten. |
| U22, Speicher | Eine gepackte Textur mit sechs Ebenen enthält alle Körperkarten in ihrer ursprünglichen Auflösung. Der Shader begrenzt die lineare Abtastung auf die Texelzentren der jeweiligen Karte. | Die Bodenkarten belegen 34.314.244 statt 78.643.204 Byte. Der Vergleich zweier frisch initialisierter Renderer auf demselben Gerät ergibt 298.816.640 Byte inaktiv und 392.157.840 Byte aktiv. Differenz 93.341.200 Byte bei einem Limit von 96.000.000. Es leben 31 Pipelines. |

Die nachgewiesenen inaktiven Kosten erforderten Änderungen an den E3-Einstiegen `cp-app/src/{stage,run,shot,bench,bench/stream}.rs`, an `cp-render/src/shader/mod.rs` und `shader/wgsl/voxel/gbuffer.wgsl` sowie an `voxel/{renderer,pipelines,ground}.rs`. Der Ausgangsstand legte in reinen E3-Befehlen sieben zusätzliche Pipelines und 24.891.664 zusätzliche GPU-Byte an. Die Shaderquelle für den aktiven Lichtpass bleibt mit den unabhängigen GPU-Prüfstandsbibliotheken kompatibel.

Im einzelnen Endlauf überschritten die Verspätung beim E3-Abstieg (25,595 ms) und die Sichtbarkeitskosten mit HiZ (0,2785 ms am P99) ihre Grenzen. In beiden benachbarten Zeitpaaren bestehen Referenz und Reparatur die jeweiligen absoluten Grenzen. Der Abstieg erreicht auf dem Reparaturstand maximal 0,502 und 0,174 ms Verspätung. Der Sichtbarkeitspass mit HiZ benötigt 0,1734 und 0,1766 ms am P99 bei einem Limit von 0,25 ms. Die nach L15 verschachtelten Fahrten sind mit Median und P99 je Einzelserie dokumentiert. [Zeitvergleich in einem Prozess](PAARVERGLEICH.md)

### Ursachen der sichtbaren Fehler

| Kameras | Befund im WP-U6-Bild | Änderung im Showcase |
|---|---|---|
| 09–12, 26–27 | Die Flächenmessung an der Kamera richtete sich nach dem Tageslicht am Boden. Das vom Okular erfasste Ziel bestimmte die Belichtung kaum. Bei 26 lag die Spanne vom 10. zum 90. Leuchtdichteperzentil bei einem Displaycode. | Das Instrument misst das aufgelöste Ziel im eigenen Gesichtsfeld. Kiesels Oberfläche wird am Terminator verfolgt. Die Aufnahme von Thalassa zeigt die vorgesehene Phase. Für Relikt liegt der Aufnahmezeitpunkt in einer dunklen Sichtperiode mit weiteren Katalogquellen im Okular. |
| 06, 15 | Die Horizontbeleuchtung am Beobachter unterschätzte das Licht auf den sichtbaren Körperflächen. 123.465 bzw. 24.693 Pixel waren in allen drei Kanälen weiß. | In der Umlaufbahn fließen Sichtfeld, Winkelausdehnung und Leuchtdichte der beleuchteten Körper in die Belichtung ein. |
| 16 | Auf dem atmosphärelosen Kiesel trugen E3-Himmelslicht und Dunst zum Bild bei. Die ursprüngliche Belichtung fiel außerdem in eine Sonnenfinsternis am beobachteten Körper. | Die Laufzeit entfernt den atmosphärischen Beitrag auf Kiesel. Der gewählte Standort zeigt beleuchtete Heimat über dem Nachthorizont. |
| 02, 03, 18, 19, 24, 25 | Der 50-pc-Katalog unterbesetzte die Nachtfelder. In Aufnahme 02 lag das untere Bildzehntel am Median bei 21 von 255 Codes. | L7 erweitert den sichtbaren Sternkatalog. In 02 liegt das mondbeleuchtete Gelände im Bild. 18 zeigt den Sternhimmel vom physischen Mittelpunkt, 19 den Planeten auf der Nachtseite. |
| 30, 31 | Die beiden Augenrichtungen am Bezugssystemwechsel verfehlten das sichtbare Motiv. Nur 70 bzw. 73 Pixel des vollständigen Bildes erreichten in einem Kanal mehr als drei Codes. | Beide Transferposen benutzen die gemeinsame inertiale Blickrichtung auf Kiesel am physischen SOI-Übergang. |
| 05 | Die Kamera stand in der Baumkrone. | Der Standort liegt auf offener Fläche, im vollständigen Kernschatten und mit freier Sicht zum Sonnenstand. |
| 04, 07, 08 | Die hohen schmalen Objekte sind 64 m hohe Türme aus der E3-Szene. Der Mond umspannt in 04 rund 55 × 56 px, in 07 rund 60 × 65 px. In 08 steht er 115° neben der Blickachse. | Die unabhängige Projektion bestätigt die Körperform. Das Gelände und die Projektion bleiben an diesen Posen erhalten. |
| 22 | Das diffuse galaktische Hintergrundlicht füllte die Nachbarschaftskarte mit einem braun-orangen Median von RGB 138/104/69. | Die Nachbarschaftskarte senkt diesen Hintergrund ab. Sternmarken und Entfernungsdarstellung verwenden die reguläre Kartendarstellung. |

### Gegenproben an den neuen Aufnahmen

Bei U12 wich Heimats Silhouettenzentrum bei Tick 216.000 in der ersten Reparaturmessung um 1,021903 px ab. Die Sonde las den unaufgelösten Tiefenpuffer der TAA-Geometrie, projizierte den Vergleichswürfel aber durch ein unbewegtes Pixelraster. Die korrigierte Sonde übernimmt die veröffentlichte Halton-Verschiebung des tatsächlich eingereichten Tiefenframes in ihre unabhängige Strahlrechnung. Sie gibt die Abweichung für das unverschobene Raster am selben Tiefenbild weiterhin aus.

Die U20-Sonde benutzte bei den drei LOD-Prüfungen den Strahl vom Auge zum geometrischen Körperzentrum. Nach Einführung der Terminatorverfolgung liegt dieser neben der optischen Achse des 0,25°-Okulars. Der erste Endlauf meldete auf dem Körperzentrumsstrahl Stufe 5 (3,5°/2°/0,25° zusammen: 5/4/5). Die Korrektur wertet die Achse des dargestellten Okulars aus und schreibt die Messung am Körperzentrum daneben. Beide Strahlen prüfen dieselben residenten, eingeblendeten Chunks mit Geometrie, drei Sekunden nach dem jeweiligen Wechsel.

Die Teleskoproute meldet zusätzlich 1.199 unangekündigte TAA-Schnitte. Eine CPU-Gegenrechnung mit derselben Ephemeride am unbewegten Stativ ergibt während des 1°-Okulars für Thalassa in genau 1.199 von 1.199 Schritten eine Verschiebung um 109,012–109,057 m im rotierenden Zielframe. In den drei Kiesel-Okularen sind es 0,278–0,291 m. Die Schnitte folgen der 50-m-Grenze im Renderframe. L22 schlägt für die reine Sprungerkennung das Bezugssystem des Stativs vor. Die ursprüngliche Rohzählung und die geltende Grenze bleiben erhalten.

Für U19 wurde zusätzlich eine feste, frontal betrachtete Ebene mit dem L15-Referenzbild `hills-0` texturiert. Eine rein geometrische Vergrößerung um den vorgegebenen Faktor 10^(21/1800) mit bilinearer Abtastung ändert bei 176.711 von 2.073.600 Pixeln mindestens einen Kanal um mehr als 48 Codes (8,522 %). Mit den vorläufigen Kartenbildern 20, 21 und 23 als jeweiliger Textur ergeben sich 2,075 %, 1,905 % und 0,040 %. In dieser Kontrolle gibt es weder eine Änderung der Textur noch einen LOD-Wechsel. Sie demonstriert einen Beitrag regulärer Bewegung zur Rohmetrik, ohne einen bestimmten Anteil der echten Zoomroute zu erklären. Die Rohgrenze bleibt unverändert (Vorschlag L20). Auf der reparierten Route überschreiten 1.324 von 3.901 Frames die Grenze, entsprechend 33,940 % gegenüber zuvor 25,865 %. Im Bereich 2–200.000 m betrifft dies 850 von 858 Frames. Bei 2×10¹⁷–2×10¹⁹ m sind es 199 von 342. Die sieben Kontrollpunkte enthalten die vorgesehenen Darstellungen. Es gab null nichtendliche Pixel.

Die Ephemeride am tatsächlichen Mittelpunkt von 18 (12,20 s) ergibt einen Winkel von 179,14° zwischen Heimat und Thalassa. Sonne und Thalassa stehen 2,73° auseinander. Das Auge hat bei 16:9 und 60° vertikalem Sichtfeld eine Bilddiagonale von 99,3°. Für das gemeinsame Abbild aller drei Ziele ist L21 offen. Aufnahme 19 steht in 100 km Höhe auf der Nachtseite, bei 178,57° Phasenwinkel.

U21 besteht im Endlauf an allen sechs Wechseln (zwei auf Kiesel, vier auf Thalassa). Bei keinem Wechsel gibt es einen TAA-Schnitt oder einen sofortigen LOD-Wechsel. Die maximale Bewegung projizierter Nicht-Zielkörper beträgt 0,02046 und 0,03143 px/Frame. Der Vorschlag L18 betrifft das unabhängig nachgewiesene Zuordnungsproblem der früheren Fahrt.

Bei 05 war der erste baumfreie Standort zwar in vollständigem Kernschatten, doch bei 83,38° Sonnenhöhe verdeckte eine Wolke die Sicht. Der zweite Standort liegt bei 134.355 s auf Heimats −Y-Fläche (−20.251,626 m, −5.916,123 m). Der nachgerechnete Sonnenanteil am Auge beträgt null, die Sonnenhöhe 23,749°. Der 7 × 7 × 21-Voxel-Test findet freien Raum über der Kamera. Die Wolkendichte längs des Sonnenstrahls beträgt 0,321 bei einer Bedeckungsschwelle von 0,54. Der Blick bei 14° schließt den Horizont ein.

Für Aufnahme 12 liefert der erste reparierte Standort bei 12.620 s zwar Relikt, aber keine einzige Katalogquelle innerhalb von 0,46° außerhalb des Körperbounds. Derselbe Standort und dasselbe 1°-Okular liefern bei 1.675.170 s sechs reale Katalogsterne in diesem Kreis. Zwei sind heller als Magnitude 11, einer heller als Magnitude 9. Relikt steht 26,20° hoch bei Phase 23,14°, die Sonne steht bei −63,56° und Kiesel bei −62,51°.

Die Aufnahme 16 bei 1.040 s fiel mit einer Sonnenfinsternis auf Heimat zusammen. Die Belichtungsrechnung benutzte die Sonnensichtbarkeit am Körperzentrum auch für den ausgedehnten Körper. Bei 1.050 s erhält das Zentrum nur 5,26 % direktes Licht, große Teile der sichtbaren Fläche sind beleuchtet. Die Gegenaufnahme bei 34.425 s zeigt Heimat mit unverschattetem Zentrum, Phase 12,0°, 24,805° über Kiesels Horizont. Bei einer Vorbelichtung von 2,24 meldet ein unabhängiger Katalogabgleich im oberen Teil dieses Bilds keinen Stern über der Fragmentgrenze. Der endgültige Blick bei 51.135 s, Phase 15,82°, enthält drei hinreichend helle Katalogquellen oberhalb des Planeten. Die Sonne steht bei −40,04°, Heimat bei +24,84°. Kiesel hat keine Atmosphäre.

Bei der Schwenkprüfung am ursprünglichen Nachtstandort veränderte eine Gegenprobe ausschließlich die Übertragung des aufgelösten Vordergrunds auf die getrennten Sternquellen. Mit realer Transmission beträgt die maximale Streuung über 323 Spuren 5,524 %, mit Transmission eins 1,401 %. Die ungünstigsten tatsächlichen Sterne stehen bei (1.242, 1.040) bzw. (1.739, 1.015) px nahe dem unteren Bildrand. Im Kontrolllauf liegen die ungünstigsten Sterne am linken Bildrand. Die Kontrollwerte werden vom Gate nicht als Beobachtung verwendet. Für die endgültige Sternmessung steht der Blick 15° vom Zenit in westlicher Richtung, während auch die weiteren reflektierenden Körper unter dem Horizont stehen. Der Schwenk läuft mit 0,3 Pixeln je Frame um die Kamera-Hochachse. Der Planetentest nutzt am selben Standort die erste dunkle Sichtperiode mit Kiesel unter dem Horizont und mindestens einem sichtbaren unaufgelösten Körper. Bei Tick 214.800 erreicht Zephyr 254 Codes Quellkontrast, Standardabweichung 0 im Stillstand und 0,480 % im Schwenk. Am Sterntermin war kein Planetenpunkt über dem Horizont.

Bei U17 meldet der reparierte Kieselflug vor der Korrektur seines Messbeginns 1.581 Verfeinerungen, davon 303 verspätet, P99 467 ms und Maximum 533 ms. E3 setzt die Stichprobe der Verfeinerungsdauer nach dem Settle und Warm-up am ersten gemessenen Frame zurück (`bench/stream.rs`). Die E4-Sonde las bisher die über den gesamten Prozess der Terrain-Verfeinerung akkumulierte Stichprobe. Der E4-Bericht weist die Aufwärmstichprobe jetzt separat aus und nutzt denselben Messbeginn wie A4. Im abschließenden Lauf lagen alle 303 verspäteten Verfeinerungen unter den 370 im Warm-up. Auf der Fahrt waren von 1.211 Verfeinerungen null verspätet (Lag-P99 und Maximum 0 ms). In der deterministischen Wiederholung bleiben 33 eingeschlossene Pixel bei 176 geprüften Tiefenbildern. Thalassa erreicht im regulären Flug 183/183 ms (Lag-P99/Maximum) und 0 unangekündigte TAA-Schnitte. Ihre 232 Tiefenprüfungen zeigen keine eingeschlossenen oder magentafarbenen Pixel.

Bei U18 bleiben nach der Bahnkorrektur 89 eingeschlossene und 0 magentafarbene Pixel in 410 Tiefenprüfungen. Alle 12.273 Frames bestehen die Invariantenprüfung, die beiden Walk-Abweichungen verschwinden. Von den verbleibenden 89 Hintergrundpixeln schneiden 28 Strahlen Level-0-Gelände auf Kiesel (7,01–10,11 km) und 35 auf Heimat (102,90–139,36 km). 26 Strahlen bleiben gegen die Belegungsdaten aller Körper frei. Das höchste `e_eye` fällt von 6,316 auf 2,123 und tritt bei 180,933 s auf. Die Framezeit liegt bei 4,51/6,61/7,83 ms (Median/P99/Maximum). Der Transfer trifft das Perizentrum bei 7.611,74 m und die Landeposition auf 0 m genau, bei 50,00 m Bodenfreiheit.

Eine Vierer-Gegenprobe trennt beim Transfer die Vorhersagedauer von der Einheit der Geschwindigkeit. Alle vier Wiederholungen spielen dieselben 12.273 Posen deterministisch auf Vulkan ab. Bei einer Sekunde Vorlauf und unveränderter Geschwindigkeit erreicht `e_eye` 2,122787, mit der korrekten Umrechnung von Simulations- in Echtzeitsekunden 0,999994. Beim regulären E3-Vorlauf von 0,5 s sind es 2,147824 bzw. 0,999994. Der Endstand verwendet 0,5 s. Er prognostiziert jede Route mit der im jeweiligen Gitter gemessenen Relativgeschwindigkeit und dem je Schritt tatsächlich verstrichenen Verhältnis von Simulationszeit zu Echtzeit. Im vierten Lauf bleiben 96 eingeschlossene Pixel, 0 magentafarbene Pixel und 0 Walk-Abweichungen. 28 der 96 Strahlen bleiben gegen die Level-0-Belegung aller Körper frei. 33 treffen Kiesel in 6,88–10,08 km Entfernung und 35 treffen Heimat in 102,90–139,36 km. Die höchste Verspätung einer Verfeinerung beträgt dort 150 ms. Die vier Zeitmessungen sind keine Leistungspaarung. Für Laufzeitvergleiche dient die verschachtelte ABBA-Serie.

Der Nachthimmel benötigt im Endlauf 0,0932/0,2355 ms (Median/P99 einschließlich fehlender Zeitstempel). Beim Galaxievolumen sind es 0,2406/0,7404 ms. Die frühere reparierte Zusatzmessung lag bei 0,2386/0,5243 ms. Der Abnahmebericht bewertet den vollständigen Lauf.

## Reparaturrunde auf `539a7985` · Erstmessung vor Codeänderungen

Vulkan, GTX 1080, Treiber 582.53, Draw-Pfad A. Der Offline-Release-Build von HEAD und der separat gebauten Referenz `d4f65059` endete jeweils mit Exitcode 0. Das Archiv, seine Build-Artefakte, der Referenzcache und die 31 Referenzbilder liegen unter `engine/target/u11-baseline/`. Die elf E2-Bilder haben 1920 × 1080 Pixel, die zwanzig E3-Bilder wie im bisherigen U11-Lauf 1280 × 720 Pixel. Beide Seiten nutzen die reguläre `shot`-Funktion mit denselben Kameraindizes und Settle-Einstellungen. Alle Cache-Pfade des Reparaturlaufs liegen im Worktree.

Für eine neue L15-Referenz im Verzeichnis `engine/`:

```powershell
$root = (Get-Location).Path
$base = [IO.Directory]::CreateDirectory((Join-Path $root 'target/u11-baseline')).FullName
$env:E2_REFERENCE = [IO.Directory]::CreateDirectory((Join-Path $base 'e2')).FullName
$env:E3_REFERENCE = [IO.Directory]::CreateDirectory((Join-Path $base 'e3')).FullName
$env:CARGO_NET_OFFLINE = 'true'
$env:CP_BACKEND = 'vulkan'
$env:CP_CACHE_DIR = Join-Path $base 'cache'
$env:CARGO_TARGET_DIR = Join-Path $base 'target'
git -C .. archive --format=tar --output="$base/source.tar" d4f65059 engine
if ($LASTEXITCODE) { throw 'git archive' }
tar -xf "$base/source.tar" -C $base
if ($LASTEXITCODE) { throw 'tar' }
Push-Location (Join-Path $base 'engine')
try {
    cargo build --offline --release -p cp-app
    if ($LASTEXITCODE) { throw 'Baseline-Build' }
    foreach ($scene in 'hills','structures','cube') {
        $count = @{ hills = 8; structures = 3; cube = 20 }[$scene]
        for ($i = 0; $i -lt $count; $i++) {
            $w, $h = 1920, 1080
            $p = Join-Path $env:E2_REFERENCE "$scene-$i-cur.png"
            if ($scene -eq 'cube') {
                $w, $h = 1280, 720
                $p = Join-Path $env:E3_REFERENCE ('{0:00}-cube.png' -f $i)
            }
            & ../target/release/cpe.exe shot --scene $scene --camera $i --width $w --height $h --out $p
            if ($LASTEXITCODE) { throw "Referenzbild $scene-$i" }
        }
    }
    & ../target/release/cpe.exe bench --scene cube --acceptance --out ../a-gates/acceptance.json
    if ($LASTEXITCODE) { throw 'E3-Messlauf' }
    & powershell -NoProfile -ExecutionPolicy Bypass -File "$root/crates/cp-app/src/universe/measure/test-gates.ps1" -Gate e3 -OutputFile "$base/a-gates/external.json"
    if ($LASTEXITCODE) { throw 'Externe E3-Suiten' }
} finally {
    Pop-Location
    Remove-Item Env:CARGO_TARGET_DIR
    $env:CP_CACHE_DIR = Join-Path $root 'target/e4-cache'
}
```

Für die zeitliche Gegenprobe verbindet `docs/bench/e4/pair/run.ps1` beide Release-Bibliotheken mit einem gemeinsamen Treiber. Ein Aufruf führt vier vollständige Flüge in der Reihenfolge Referenz, HEAD, HEAD, Referenz aus. Jeder Lauf erzeugt einen regulären Routenbericht einschließlich Median und P99. Der Treiber verwendet die Produktions-CLI, denselben Backend und einen lokalen Cache. Die vier Dateien unter `target/u11-baseline/a-gates/paired/flight/` liefern die beiden zeitlich benachbarten Vergleichspaare für L15.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File docs/bench/e4/pair/run.ps1 -Route flight
$env:CP_E4_EVALUATE_REPORTS='1'
.\target\release\cpe.exe universe bench --acceptance
Remove-Item Env:CP_E4_EVALUATE_REPORTS
```

| Gate | Neu ausgeführte Tests | Ergebnis |
|---|---:|---|
| U1 / U2 / U3 / U4 / U5 | 13 / 5 / 2 / 13 / 3 | Alle bestanden, jeder Cargo-Aufruf Exitcode 0. U1 misst 104,6 und 618,4 ns/Zustand. |
| U6 / U7 / U8 / U9 / U10 | 17 / 19 / 12 / 2 / 1 | Alle bestanden, jeder Cargo-Aufruf Exitcode 0. |
| U23 / U24, Crate-Anteil | 5 / 1 | Alle bestanden, jeder Cargo-Aufruf Exitcode 0. |

### Sortierung der Erstmessung

Der vollständige vorläufige Lauf auf `539a7985` endete mit Exitcode 1. Der bisherige WP-U6-Auswerter meldete 14 von 26 bestanden. Mit der neuen L15-Referenz und den vier verschachtelten Flügen bestehen **15 von 26**, ebenfalls Exitcode 1. Gegenüber WP-U6 kamen U11, U20 und U26 hinzu. Sämtliche angeforderten Messberichte liegen vor.

| Gate | Erstmessung auf dem Reparaturbranch | Einordnung vor der Reparatur |
|---|---|---|
| U11, Bilder | 11 E2- und 20 E3-PNGs byte-identisch mit `d4f65059`, 0 abweichende Pixel und Kanalmaximum 0. Exitcode 0. | Messfehler der historischen Referenz. Für die Legacy-Bilder ist kein Eingriff erforderlich. Der Vergleich der A-Gates folgt separat. |
| U11, A1 | Auf Referenz und HEAD identische 243 / 201 / 301 / 359 eingeschlossene Hintergrundpixel in 491 / 141 / 322 / 181 Tiefenprüfungen. Auch die 20 Negativkontrollen ohne Wände sind identisch (2.860 magentafarbene Pixel). | Bereits auf der Referenz vorhandener E3-Befund. Die vollständigen Folgen der Einzelmessungen und die jeweiligen Summen stimmen auf allen fünf Läufen überein. A1 erfüllt L15. |
| U11, A9 | Von 400 Fade-Familien liegen auf beiden Ständen 72,5 % im Limit. Alle Bildmesswerte der vier Routen sind identisch. Nur die Ausführungsdauer unterscheidet sich (Referenz 2.529,5 s, HEAD 2.615,4 s). | Der Fade-Befund liegt bereits auf der Referenz vor. Der numerische Teil von A9 erfüllt L15. |
| U11, A10 | Auf Referenz und HEAD beträgt die Verschiebung über 18.045 Spalten am P95 0,5630695 Zellen und maximal 1,424586451 Zellen. | Bereits auf der Referenz vorhanden. Alle Einzelmessungen, auch auf der flachen Kontrollszene, stimmen exakt überein. A10 erfüllt L15. |
| U11, A5/A6 | Der einzelne HEAD-Flug hatte 12 Frames über 20 ms, Selektion und Items/Uploads P99 603 und 954 µs. Bei der verschachtelten Wiederholung bestanden beide Stände in beiden Paaren jeweils alle drei Grenzen. | Lastschwankung im Einzellauf. Die vier Verteilungen stehen unten. |
| U11, Start des reinen E3-Renderers | Die beiden tatsächlich gestarteten `cube`-Renderer melden 16 Pipelines auf `d4f65059` und 23 auf HEAD. Mit Hook A (`af404c2f`) stieg die Zahl auf 18, mit der zweiten Leistungsrunde (`df932d26`) auf 23. | Realer zusätzlicher Startaufwand auch für ein E3-Kommando, das das Universum nie aktiviert. Die Zahl der erzeugten Pipelines ist unabhängig von der Maschinenlast. §5.3 verlangt weiterhin, alle für den gewählten Renderer benötigten Pipelines vor dem ersten Frame anzulegen. |
| U11, GPU-Speicher des reinen E3-Flugs | `flight` weist auf der Referenz 284.994.064 Byte aus, auf HEAD 309.885.728. Davon entfallen 24.883.200 zusätzliche Byte auf Renderziele (53.913.600 → 78.796.800) und 8.464 auf den Posten `objects` (57.984 → 66.448). Jeweils 492 Stichproben bei 1080p. | Reale Kosten des inaktiven Universums. Der Framegraph reserviert ab `eb2ff29b` eine zusätzliche RGBA16F-Himmelstextur (16.588.800 Byte) und ab `af404c2f` zusätzlich eine RG16F-Geschwindigkeitstextur (8.294.400 Byte). Beide Größen erklären die gesamte Differenz der Renderziele. |
| U12 | 10 von 12 Punkten im 8-Bit-Differenzbild, 12 von 12 im linearen GPU-Bild. Für Cinder bei Tick 0 und Zephyr bei Tick 144.000 beträgt die Spitzendifferenz dort 0,005628 bzw. 0,002384. Alle zwölf Spitzen liegen 0,7071 px vom projizierten Mittelpunkt entfernt (Limit 0,75 px). | Messfehler. Der Detektor verliert das Signal in der Darstellung. Zwei ansonsten gleiche Aufnahmen der Himmelsschicht mit bzw. ohne Ziel, fester Vorverstärkung 65.536 und anschließender Rückrechnung belegen die Positionen. |
| U13 | Bei 101,25° misst die Sonde 0,589 beleuchteten Flächenanteil, die analytische direkte Beleuchtung ist 0. Bei 11,25° misst sie 0,536 statt 0,890. | Messfehler und reale Abweichung. Die Schwelle für Gesamthelligkeit zählt reflektiertes Licht mit. Auch die Differenz zu einer Aufnahme ohne direkten Sonnenstrahl weicht ab. Die Zahlen der Gegenprobe stehen unten. |
| U14 | Beim Eintritt bei 2.975 s misst die GPU 0,017719 gegenüber 0,072117 im Kontrollbild, entsprechend 24,57 %. Bei vollständigem Schatten desselben Ereignisses (3.005 s) misst sie 0,00014676 gegenüber 0,073314, entsprechend 0,2002 %. | Messfehler beim Zeitpunkt der Ganzkörperprobe. Die unveränderte GPU-Beleuchtung besteht das 10-%-Limit für Kiesel im Kernschatten. |
| U15 | Größte Flussfehler für Kiesel, Thalassa und Glacia 70,44 / 69,65 / 86,37 %. Größte Einzelschritte 192,07 / 153,60 / 289,77 %. | Realer Fehler im gemessenen Übergang. Der Photometer setzt zusätzlich für jede Einzelaufnahme die zeitliche Historie zurück. Bei 8 px auf Glacia liefert eine Einzelprobe 29,5 % des Sollflusses, nach 32 statischen Historienframes nur 18,2 %. Bei 1,99 px liefern beide Verfahren 99,9 %. Der Verlust bei Geometrie bleibt auch mit Historie bestehen. |
| U16 | 48 Sterne, Zenit 5,925 × 10⁻⁷, größtes Schwenk-σ/Mittel 2,745 %. Mittags 0 bestätigte Sterne. | Reale Abweichungen. Im ursprünglichen Frustum stehen nur 167 Katalogsterne. Eine Zählung derselben prozeduralen Sterne bis 150 pc liefert über den ganzen Himmel 10.788 bis Magnitude 6,5 statt 1.453 bis 50 pc. |
| U17 | Kiesel 33 eingeschlossene Pixel, Verfeinerung P99/Max 467/533 ms. Thalassa 416/416 ms und 1 unangekündigter Schnitt. Framezeit P50/P99/Max 2,48/5,32/34,12 ms auf Kiesel und 2,27/5,56/8,49 ms auf Thalassa. | Reale Bild-, Kamera- und Streamingbefunde. Die einzelne Framezeitspitze ist Laststreuung. Vier Läufe desselben Codes in einem Prozess ergeben P50/P99/Max 4,64/6,20/11,44, 2,88/6,50/9,62, 3,45/6,50/11,45 und 3,59/6,59/11,27 ms. In allen vier Läufen bleibt der Verfeinerungs-P99 bei 467 ms. |
| U18 | Bei 410 Tiefenprüfungen erneut 564.259 eingeschlossene und 34.728.273 magentafarbene Pixel, 2 Walk-Differenzen. Framezeit P50/P99/Max 2,30/6,31/9,73 ms. | Reale Fehler, einschließlich der nachgewiesenen Geländedurchdringung. Die frühere 32,32-ms-Spitze ist in diesem Lauf ausgeblieben. |
| U19 | 25,865 % der Frames über der Bildänderungsgrenze. Framezeit P50/P99/Max 1,79/10,64/32,53 ms. 0 nichtendliche Pixel. | Reales Bildproblem auf der Zoomroute. Auch die Timingüberschreitung ist reproduzierbar. Im ersten verschachtelten Kontrolllauf liegen erneut zwei Frames über 20 ms, bei P50/P99/Max 1,90/8,78/23,99 ms. |
| U20 | Framezeit P50/P99/Max 2,61/6,39/9,96 ms. Peilfehler maximal 0,576 px über 1.801 Frames. Nach dem Schließen bleiben 97,76 % der primären Blätter. | Der historische Timingbefund ist im neuen Lauf ausgeblieben. Die blaue Okularansicht ist separat reproduzierbar. |
| U21 | Bei t = 13,267 s ist F weiterhin System und N leer, nur die Szene ändert sich. Die Summe der maximalen RGB-Kanaldifferenzen ist ein einziger 8-Bit-Code im gesamten Bild von 2.073.600 Pixeln, Median zuvor 0. | Tatsächlicher Verstoß gegen die wörtliche Bildbedingung. Messfehler der kausalen Zuordnung. Mit festgehaltener Szene sind die vollständigen Bilder 795, 796 und 797 jeweils byte-identisch mit der regulären Aufnahme. Der Ein-Code-Schritt entsteht bei unveränderter Szene ebenfalls. |
| U22 | Nacht-Himmel P50/P99 0,266/0,828 ms, Galaxie P99 3,132 ms, Beleuchtungsdelta z. B. auf der Nachtroute P50/P99 −0,002/1,782 ms. 109.816.912 zusätzliche Gerätebytes, davon 78.643.204 für Bodenkarten. 30 Pipelines. | Reale Budgetüberschreitungen. Die Lichtmessung erfasst bisher nur `lighting`, ohne den Kachelpass aus Leistungsrunde 2. Die Größen der Karten reichen von 86 bis 640 Texeln, während jede der 48 Flächen 640² RGBA-Texel belegt. |
| U23/U24 | 332 Beobachterblätter, höchste Stufe 0, primärer Lag 0. Vorhersage für alle 24 Posen bestanden. | Bestanden. |
| U25 | 0 von 3 unabhängigen Bewertungen. | Ausstehender externer Abnahmenachweis. |
| U26 | `check.ps1` einschließlich Format, Clippy mit `-D warnings` und Workspace-Tests, Exitcode 0. | Bestanden. Die veraltete Assertion ist bereits auf dem Ausgangsstand entfernt. |

Die acht externen E3-Testsuiten für A9, A12, A14, A15, A17 und A18 bestanden auf HEAD mit jeweils Exitcode 0. Die A18-Kalibrierung maß für 5.000 Draws 0,927 ms G-Buffer und 0,0364 ms Culling, für 20.000 Draws 1,062 und 0,0518 ms.

Auf der archivierten Referenz bestanden dieselben acht Suiten ebenfalls mit jeweils Exitcode 0. In A18 lagen ihre Werte für 5.000 Draws bei 0,767 und 0,0362 ms, für 20.000 Draws bei 0,886 und 0,0520 ms. Beide Stände bestehen die absoluten A18-Grenzen.

Der E3-Lauf auf HEAD dauerte 4.935,8 s. A1 meldet auf den vier Routen 243 / 201 / 301 / 359 eingeschlossene Pixel in der Löchersonde. A9 erreicht 72,5 % der Fade-Familien im Limit, A10 misst 0,563 Zellen am P95 und maximal 1,425. A5 und A6 verfehlen die Grenzen ausschließlich auf `flight`. Bei 14.712 Frames liegen P50/P99/Max der Framezeit bei 4,89 / 6,84 / 61,07 ms, 12 Frames über 20 ms. Die CPU-Selektion braucht P50/P99 35,1 / 603,1 µs, Items und Uploads 36,7 / 953,5 µs. A4 und A14 bestehen hier bereits als absolute Gates.

Der E3-Referenzlauf aus `d4f65059` dauerte 4.673,7 s und endete mit Exitcode 0. Der E3-Befehl meldet die Gate-Ergebnisse im JSON. A1, A9 und A10 sind bei exakt gleichen Fehlerwerten auf beiden Ständen rot. Alle weiteren im E3-Befehl gemessenen Gates bestanden auf der Referenz. Auf `flight` betrugen P50/P99 der Framezeit dort 5,67 / 6,59 ms, kein Frame lag über 20 ms. Die größte Verspätung betrug 0,905 ms gegenüber 54,450 ms auf HEAD. Die P99-Werte für Selektion und Items/Uploads lagen bei 492,2 / 749,5 µs. Für die zeitliche Einordnung von A5 und A6 gelten die verschachtelten Flüge, da diese beiden vollständigen Abnahmeläufe nacheinander stattfanden.

| U11, vier Flüge in einem Prozess (je 14.712 Frames) | Frame P50/P99/Max, ms | Frames > 20 ms | Verspätung max., ms | Selektion P50/P99, µs | Items/Uploads P50/P99, µs |
|---|---:|---:|---:|---:|---:|
| Referenz 1 | 5,390 / 6,832 / 7,46 | 0 | 2,425 | 45,7 / 442,5 | 51,5 / 725,7 |
| HEAD 1 | 5,248 / 6,854 / 11,97 | 0 | 3,825 | 42,2 / 477,6 | 50,7 / 757,1 |
| HEAD 2 | 5,31 / 6,74 / 10,45 | 0 | 0,628 | 41,2 / 471,5 | 46,2 / 777,7 |
| Referenz 2 | 5,33 / 6,86 / 7,26 | 0 | 0,105 | 42,3 / 492,6 | 47,4 / 771,9 |

U18 meldet zusätzlich `e_eye` maximal 6,316 und einen unangekündigten Schnitt. Beide Walk-Abweichungen betreffen Kiesel bei Level 1. In Stream-Frame 11.712 ergibt die inkrementelle Selektion `e = 5,939`, in Frame 12.096 `e = 7,940`, der vollständige Walk jeweils 0. Bei U22 erreicht die Zoomroute die höchsten CPU-Werte mit P99 1.535 µs für E4 und 1.792 µs für die Selektion. Auch Thalassa, Nacht, Finsternis und Teleskop überschreiten hier jeweils mindestens eines der 500-µs-Budgets.

### Geometrische Gegenproben am Ausgangsstand

| Befund | Messung | Einordnung |
|---|---|---|
| 04, 07, 08 · hoher Balken | Die acht Ecken Kiesels liegen in 04 bei x = 933–988 und y = 513–569 px, in 07 bei x = 930–990 und y = 508–573 px. In 08 steht Kiesel 115,35° von der Blickachse entfernt. Der 64 m hohe Steinturm von Heimat projiziert sich jeweils an die Stelle des Balkens, mit y = 804–989, 681–841 und 821–1016 px. | Vordergrund und Mond sind zwei verschiedene Objekte. Für den Balken ist keine Änderung an der Projektion begründet. |
| 02, 05, 16, 30/31 · Kameras | In 02 liegt die Bildmitte 45,60° über dem Horizont bei 60° vertikalem Sichtfeld. In 05 sieht die Kamera bei Tick 77.280 die gesamte Sonnenfläche. In 16 steht die Sonne auf Kiesel 72,86° über dem Horizont, Heimat hat einen Phasenwinkel von 162,26°. Beim Transfer liegt Kiesels Zentrum am Übergang 77,15° bzw. 77,13° neben der Blickachse. | Reale Fehler der Bildauswahl. Der fehlende Boden in 02 lässt sich bereits aus dem Blickwinkel erklären. |
| 06, 15, 16 · Standort und Beleuchtung | Der Beobachter in 06 befindet sich 34.186 m über Kiesel, weit außerhalb einer Atmosphäre. In 15 beträgt die Höhe über Kiesels tatsächlichem Gelände −3,30 m. Ein Standort auf der −Z-Fläche bei x = −2.475 m, y = 0 m liefert bei 158.520 s Heimat 1,02° über dem Horizont und die Sonne bei +64,95°. Am ursprünglichen Standort von 16 steht Heimat bei 1.040 s in einer Phase von 0,234° und die Sonne bei −89,90°. | Die Belichtungsrechnung für 06 verwendet einen lokalen Nachthorizont. 15 durchdringt zusätzlich das Gelände. Die Ephemeride liefert für 15 und 16 die geforderten Motive ohne Änderung der Umlaufbahnen. |
| U14 · Zeitpunkt der Mondfinsternis | Bei 2.975 s empfängt Kiesels Zentrum noch 0,973 % des direkten Sonnenlichts. Ein unabhängiges 24 × 24-Raster je sichtbarer Würfelfläche ergibt zu diesem Zeitpunkt 12,30 % des unverschatteten direkten Flusses. Bei 3.005 s sind im selben Ereignis Zentrum und alle Rasterpunkte vollständig im Kernschatten. Der WP-U6-GPU-Wert am frühen Zeitpunkt beträgt 24,57 % einschließlich indirektem Licht und Material. | Der Zeitpunkt der bisherigen Ganzkörpermessung liegt im Eintritt. |
| U16 · Nachtkatalog | Bei Tick 214.800 liegen bei 60° vertikalem Sichtfeld und 16:9 genau 167 der 1.453 Katalogsterne bis Magnitude 6,5 im Frustum. Gelände, Extinktion und Nachweisgrenze können die Zahl weiter reduzieren. | Der vorhandene Katalog kann in dieser Ansicht keine 300 Nachweise liefern. L7 erlaubt bei diesem Befund Leuchtkraftklassen jenseits von 50 pc. |
| U17 · Thalassa | Die Kamera dreht sich vom ersten zum zweiten Routensample um 130,90°. Der reine 60-Hz-Durchlauf verwendet dieselbe Ephemeride und dieselbe Orientierung wie der Renderer. | Reale Unstetigkeit der Route. |
| U18 · Transfer | Bei 60 Hz liegen 541 Kameraposen unter der von der Runtime verwendeten Geländeoberfläche. Die größte Eindringtiefe beträgt 912,79 m bei 195,98 s. Der Blick springt beim SOI-Wechsel um 142,77° bei 85,60 s. | Reale Fehler der Landekurve und der Kameraorientierung. Der Orbitwechsel selbst ist stetig. |

Am ersten Sonnenfinsternistermin (Tick 61.680) schneidet die von der Sonne durch Kiesel verlängerte Schattenachse Heimats +Z-Fläche. Beim Geländepunkt (−4.372,91 m, −468,48 m) beträgt die Sonnensichtbarkeit am 1,7 m hohen Auge genau 0. Ein 7 × 7 × 21-Voxel-Volumen über der Kamera enthält ausschließlich Luft. Die Thalassa-Route passiert ihre Streckenmitte bei 12,20 s und 100 km Anflughöhe bei rund 17,07 s (gemessen 99.772 m). Die bisherigen Kamera-Zeiten 57,5 und 88 s liegen bereits in der küstennahen Flugphase.

**Bilddaten des alten Kontaktbogens.** Kamera 06 enthält 123.465 reinweiße RGB-Pixel, Kamera 15 enthält 24.693. Im Okular von 26 und 27 liegen die Perzentile 10 und 90 der Helligkeit bei 129 und 130 von 255. In 30 und 31 überschreiten nur 70 bzw. 73 von 2.073.600 Pixeln in einem Farbkanal den Wert 3. Der Median von 16 ist RGB (158, 176, 201), der von 22 ist (138, 104, 69). Die Messung bezieht sich bei Okularbildern auf den mittleren Kreis mit Radius 0,45 × Bildhöhe, sonst auf das ganze Bild.

**Okular und Terminator.** Eine unabhängige Strahl-Würfel-Projektion über das runde Okular ergibt für 10, 26 und 27 jeweils 7.232 von 7.232 Strahlen auf derselben sonnenabgewandten Kieselfläche. Der Terminator liegt außerhalb des Ausschnitts. Das Blau kann hier Vordergrundstreuung in Heimats Tagatmosphäre sein, obwohl der Blick überall auf eine Oberfläche trifft. In 09 treffen 1.453 Strahlen direkt beleuchtete Flächen, in 11 sind es 1.184. Relikt nimmt in 12 einschließlich seiner Nachtseite nur 47 der 7.232 Proben ein. Diese geometrischen Befunde sind unabhängig von der Textur oder der Belichtung.

**U17.** Ein unabhängiger Strahltest gegen die Level-0-Belegung ergibt für 24 der 33 eingeschlossenen Pixel auf Kiesel einen Geländetreffer und für 9 einen freien Strahl. Der Lückenzähler bleibt im Erstbericht bei 33.

**U22.** Auf 300 Finsternisframes kostet der separate Kachelpass 0,0278 ms im Median und 0,0289 ms am P99. Einschließlich Kacheln beträgt das gepaarte Lichtdelta −0,251 / +0,274 ms (Median / P99), in der Inaktiv-gegen-inaktiv-Kontrolle +0,002 / +0,380 ms. Bei Nacht fallen keine Kacheln an. Dort sind es −0,000064 / +0,374 ms, bei inaktiver Kontrolle +0,002 / +0,242 ms. Die bisherige CPU-Abgrenzung für E4 ergibt auf Nachtframes 279 / 525 µs, nach Abzug der vollständig gemessenen Streamingarbeit 135 / 265 µs.

**U12.** Bei den beiden fehlenden Nachweisen liefert die Ephemeride an Heimats Standort 2,0864 × 10⁻⁴ W/m² für Cinder bei Tick 0 und 1,9043 × 10⁻⁴ W/m² für Zephyr bei Tick 144.000, jeweils vor atmosphärischer Extinktion. Die Sonnensichtbarkeit am Ziel beträgt in beiden Fällen 1. Jeweils mindestens eine sonnenbeschienene Würfelfläche ist vom Beobachter aus sichtbar.

**U13.** Bei 11,25° ergibt das Abschalten nur der direkten Sonne bei unverändertem Material und reflektiertem Licht einen Flächenanteil von 0,623 mit Differenz über 10⁻⁵. Bei 101,25° beträgt er noch 0,442. Verkleinert man nur zur Diagnose den Schattenwürfel auf den halben Radius, steigen die Werte auf 0,984 und 0,764. Beim ersten Blick begrenzt der reguläre Schattenwürfel das direkte Licht auf 1.320 von 3.063 Terrainpixeln auf weniger als ein Zehntel. Die regulären Aufnahmen verwenden fortlaufende TAA-Jitterphasen. Für die endgültige Messung des Direktanteils müssen Referenz und Kontrolle dieselben Pixelstrahlen verwenden.

**U16.** Am ursprünglichen Zenit stammen rund 5,92 × 10⁻⁷ aus dem Szenenpass und 4,75 × 10⁻¹⁰ aus der separaten Himmelsschicht. Zwei weitere GPU-Aufnahmen bei jeweils rund −20° Sonnenhöhe ergeben zusammen 4,130 × 10⁻⁷ (5.882 s) und 4,192 × 10⁻⁷ (77.928 s). Zum zweiten Termin liegen auch die zusätzlichen Planetenlichtquellen unter dem Horizont. Eine andere Uhrzeit allein beseitigt die Überschreitung nicht.

**U15.** Bei 1,00 px betragen die Quotienten aus gemessenem und erwartetem Fluss auf allen drei Körpern gerundet 1,000. Bei 1,99 px liegen sie zwischen 0,999 und 1,000. Bei 8,00 px, also bei vollständig gezeichneter Geometrie, liegen sie für Kiesel, Thalassa und Glacia bei 1,043, 0,622 und 0,453. Der Befund grenzt die Abweichung auf Geometrie und Überblendung ein.

**U22-Speicherbezug.** Die bisherige Sonde lädt E4 im selben Renderer, der bereits im leeren 1080p-Frame 24.883.200 Byte zusätzliche Renderziele und 8.464 Byte Uniforms reserviert. Damit misst die Differenz von 109.816.912 Byte nur das nachträgliche Laden. Für den Vergleich mit dem E3-Renderer ergibt sich vor dem Packen der Bodenkarten rechnerisch 134.708.576 Byte. Die korrigierte Sonde erfasst beide Renderer nacheinander auf demselben Gerät.

**U22-Startzeit.** §6.8 begrenzt die Startarbeit für Sternkatalog, Bakes und Karten auf 3 s. `settle_in_mode` addiert auch das anschließende Laden des Terrain-Ausschnitts und dessen Verfeinerung. Auf Kiesel meldet die Sonde so 8.533 ms, davon separat 6.986 ms bis zur Gelände-Residenz. Auf der Nachtroute sind es 5.356 ms mit 3.866 ms Gelände-Settle. Für die E4-Startarbeit verbleiben näherungsweise 1.548 bzw. 1.490 ms. Die Gelände-Settle-Zeit gehört weiterhin zum eigenen Settle-Bericht.

**U19-Kamerabahn.** Beim Herauszoomen bewegt sich die Karte rückwärts entlang der anfänglich nach oben gerichteten Blickachse. Von 3.901 Posen liegen 641 im Gelände. Der erste Eintritt liegt bei D = 5,86 m. In 18,03 km Zoomdistanz erreicht die Kamera auf dem Rückweg 8.869 m unter der Geländeoberfläche. Für diese Gegenprobe wurde dieselbe Gelände-Höhenfunktion wie in der Runtime verwendet.

**U16-Nachthimmel.** Am Start der Nachtroute steht die Sonne bei −44,64°. Glacia steht über dem Horizont (Skalarprodukt mit Zenit 0,869) und liefert 3,277 × 10⁻⁵ Beleuchtungseinheiten vor dem Kosinusfaktor. Zephyr trägt weitere 5,36 × 10⁻⁷ bei. Die mit den aktuellen Körperdaten berechnete Zenit-Himmelsfarbe hat vor dem Sky-Gain eine Leuchtdichte von 1,515 × 10⁻⁶; der Gain beträgt 0,244. Der Nachtboden allein hat 6 × 10⁻⁹. Die Quellen erklären, warum eine Änderung allein am Sternkatalog den gemessenen Zenitwert nicht beheben kann.

### Zeitliche Gegenproben auf dem unveränderten E4-Stand

Je Zelle stehen Median / P99 / Maximum in Millisekunden. Die vier vollständigen Wiederholungen verwenden den gleichen Stand und den gleichen Prozess. Bei Kiesel bleibt die P99 der verspäteten Verfeinerungen in allen vier Läufen bei 467 ms. Beim Zoom überschreiten 2, 1, 2 und 1 Frames die 20-ms-Grenze.

| Route | A1 | B1 | B2 | A2 |
|---|---:|---:|---:|---:|
| Kiesel | 4,64 / 6,20 / 11,44 | 2,88 / 6,50 / 9,62 | 3,45 / 6,50 / 11,45 | 3,59 / 6,59 / 11,27 |
| Transfer | 4,05 / 6,26 / 9,63 | 3,59 / 6,16 / 9,77 | 4,02 / 6,26 / 10,57 | 2,72 / 5,75 / 208,32 |
| Zoom | 1,90 / 8,78 / 23,99 | 1,92 / 8,82 / 20,53 | 1,92 / 8,85 / 23,05 | 1,92 / 9,03 / 24,35 |
| Teleskop | 3,79 / 6,39 / 10,98 | 2,97 / 5,70 / 11,95 | 2,96 / 6,42 / 13,11 | 2,46 / 6,35 / 12,62 |

Der Transfer-Ausreißer in A2 enthält 191,68 ms verspäteten Framebeginn. In den drei anderen Durchläufen ist der höchste Zeitversatz 1,95 ms. Beim Zoom bleiben die Spitzen trotz rechtzeitigem Framebeginn in allen vier Durchläufen bestehen.

## Historischer Messlauf WP-U6

**12 von 26 Gates bestanden.** Grün sind U1–U10, U23 und U24. U11–U22, U25 und U26 verfehlen mindestens eine Anforderung. Die zwei nicht erkannten Planetenpunkte von U12 und die ausstehenden Bewertungen von U25 sind im Abnahmebericht einzeln gekennzeichnet.

Arbeitsverzeichnis für die Beispiele ist `engine/`. Die Berichte stammen aus dem WP-U6-Arbeitsstand auf der GTX 1080 mit Vulkan und Draw-Pfad A. Während des Laufs fanden weitere Builds auf dem Rechner statt. Die verbindliche Zeitmessung erfolgt auf der ruhenden Maschine.

```powershell
$env:CARGO_NET_OFFLINE = 'true'
$env:CP_BACKEND = 'vulkan'
$env:CP_CACHE_DIR = Join-Path $PWD 'target/wp-u6-cache'
cargo build --offline --release -p cp-app
.\target\release\cpe.exe universe shot --camera 6 --out target/eclipse-orbit.png
.\target\release\cpe.exe universe shot --route transfer --time 1 --out target/transfer.png
.\target\release\cpe.exe universe bench --route kiesel --frames 600 --out target/kiesel-600.json
.\target\release\cpe.exe universe bench --route transfer --check --out target/transfer-check.json
.\target\release\cpe.exe universe probe phases
$env:E2_REFERENCE = (Resolve-Path '../../../cubeplanet/engine/target/acceptance-e3/a18').Path
$env:E3_REFERENCE = (Resolve-Path '../../../cubeplanet/engine/target/beauty-e3/round-6').Path
.\target\release\cpe.exe universe bench --acceptance
```

Die Abnahme schreibt pro Gate Grenzwert, Einzelmessungen und Urteil. Ein fehlgeschlagenes oder unvollständig gemessenes Gate ergibt Exitcode 1. Die Einzelberichte lassen sich ohne GPU erneut auswerten, indem für denselben Befehl `CP_E4_EVALUATE_REPORTS=1` gesetzt wird. Eine unterbrochene Messung übernimmt mit `CP_E4_REUSE_REPORTS=1` vorhandene Einzelberichte. `CP_E4_REFRESH_REPORTS` benennt dabei die neu zu messenden Berichte als kommagetrennte Dateistämme. [Abnahmebericht](acceptance.json)

Die 32 Vollbilder sind nach den Kameras 00–31 benannt. Der Kontaktbogen folgt derselben Reihenfolge, von links nach rechts und von oben nach unten. Die drei unabhängigen Bewertungen für U25 gehören zur anschließenden Beauty-Runde. [Kontaktbogen](../../../../showcase/showcase.png)

## Crate-Tests U1–U10

Die Testanzahl zählt ausgeführte Rust-Tests. Bei Prüfungen mit vielen Stichproben steht zusätzlich der Umfang der geprüften Aussage in der Tabelle. Die unveränderten Suiten U1–U6 und U8–U10 stammen aus dem fortgesetzten WIP-Lauf. U7 lief erneut einschließlich der Identitätstests.

| Gate | Ergebnis | Messung oder geprüfter Grenzwert |
|---|---|---|
| U1 · Kegelschnitte | bestanden | 13 Tests. Elliptischer Zweig 107,4 ns/Zustand bei einer Grenze von 250 ns. Universeller Zweig 621,2 ns/Zustand bei einer Grenze von 1.000 ns. |
| U2 · Einflusssphären | bestanden | 5 Tests einschließlich des erweiterten Release-Laufs mit 14.000 Kegelschnitten. Ereignistick und -typ stimmen mit der Referenz überein. |
| U3 · Atmosphäre | bestanden | 2 Tests. Sie prüfen unter anderem 10.000 auswärts gerichtete Strahlen und die Reichweite auf Heimat von 41.308 ± 1 m. |
| U4 · Schwerkraft | bestanden | 13 Tests. Außerhalb des Kepler-Radius stimmt das Feld an 10.000 Punkten pro Körper mit dem Punktmassenfeld bis auf eine relative Toleranz von 10⁻¹⁴ überein. |
| U5 · Bezugssysteme | bestanden | 3 Tests. Bei den Hin- und Rücktransformationen über 1.000 Ticks gelten 10⁻⁶ m und 10⁻⁹ m/s als Fehlergrenzen. |
| U6 · Photometrie und Sterne | bestanden | 17 Tests. Der Laufzeitkatalog enthält 1.453 Sterne bis Magnitude 6,5. Der separate Testkatalog mit Seed `0x00c0ffee` trifft seinen Referenzwert von 1.374. Die Silhouettenprüfung umfasst 2.000 Posen. |
| U7 · Inhalte und Identität | bestanden | 19 Tests. Ein zusätzlich definierter Mond durchläuft mit den acht vorhandenen Gittern 120 Frames. |
| U8 · Himmel | bestanden | 12 GPU-Tests. Die Splat-Prüfung umfasst 1.000 Subpixelpositionen und einen 64-Frame-Schwenk. |
| U9 · Körperbeleuchtung | bestanden | 2 GPU-Tests. Unter anderem liegen die geprüften Lambert-Leuchtdichten innerhalb der 2-%-Toleranz. |
| U10 · Finsternisfaktor | bestanden | 1 GPU-Test mit 30 Konfigurationen zu je 1.000 Pixeln und einer Fehlergrenze von 0,02 nach 32 TAA-Frames. |

## Integration U11–U26

| Gate | Ergebnis | Messung und Grenze |
|---|---|---|
| U11 · E2/E3 | verfehlt | Alle 11 E2-Bilder bleiben unter 0,05 % abweichenden Pixeln. Der bestehende Referenztest prüft zusätzlich eine maximale Kanaldifferenz von 2 und misst auf den Hügelbildern bis zu 19. 16 von 20 E3-Bildern überschreiten die Pixelgrenze, maximal 15,818 %. Von A1–A19 verfehlen A1, A4, A5, A6, A9 und A10 ihre Grenzen. |
| U12 · Positionen | verfehlt | Die acht Silhouetten liegen mit maximal 5,79 % Flächenfehler und 0,516 px Schwerpunktfehler innerhalb von 10 % und 1 px. 10 von 12 erwarteten Planetenpunkten wurden erkannt. Für die zwei fehlenden Punkte gibt es keinen Pixelabstand. Beide ergänzenden GPU-Tests sind grün. |
| U13 · Phasen | verfehlt | Bei acht Kiesel-Phasen beträgt der größte absolute Fehler des beleuchteten Flächenanteils 0,589 bei erlaubten 0,05. Die Flächen-Leuchtdichteverhältnisse weichen um bis zu 41,65 % ab, erlaubt sind 10 %. Thalassas beleuchteter Anteil beträgt 0,485 bei geforderten 0,42–0,58. |
| U14 · Finsternisse | verfehlt | Im Orbit liegen der Flächenfehler bei 4,05 % und der Schwerpunktfehler bei 0,219 % der Schattenbreite. Am Boden bestätigen Tiefen- und HDR-Auslesung den Messpunkt. Direktlichtverhältnis und Sonnenbeitrag der Himmelsebene betragen dort jeweils 0. Kiesels Leuchtdichte erreicht im Mondschatten 24,57 % der unverdeckten Kontrolle, erlaubt sind 10 %. |
| U15 · Helligkeitsübergang | verfehlt | Je 300 Frames von 8 bis 1 px bei 45° Phasenwinkel. Der größte Flussfehler beträgt für Kiesel 70,44 %, für Thalassa 69,65 % und für Glacia 86,37 %, erlaubt sind 15 %. Der größte Einzelschritt beträgt 289,77 %, erlaubt sind 3 %. |
| U16 · Sterne | verfehlt | 48 bestätigte Sterne in der Nacht bei geforderten ≥ 300, mittags 0. Von fünf mittäglichen Kandidaten verschwindet keiner beim Abschalten des Sternkatalogs. Zenitradianz 5,925 × 10⁻⁷ bei einer Grenze von 10⁻⁸. Größte relative Streuung beim Schwenk 2,75 % bei erlaubten 2 %, beim gemessenen Planetenpunkt 0,48 %. |
| U17 · Kiesel und Thalassa | verfehlt | 5.263 bzw. 6.952 validierte Frames, je ein Settle. P99 der Framezeit 5,24 bzw. 6,41 ms. Kiesel hat 33 eingeschlossene Hintergrundpixel, Thalassa 0. Bei verzögerten Verfeinerungen auf Kiesel liegt P99 bei 467 ms, das Maximum bei 533 ms. Grenzen sind 250 und 500 ms. Auf Thalassa trat ein unangekündigter TAA-Schnitt auf. |
| U18 · Transfer | verfehlt | Übergabe genau bei Tick 245.390 mit 0 m und 0 m/s Sprung. Periapsis 7.611,74 m bei geforderten 7.500–10.000 m, Landung bei 50,00 m. Von 12.273 Frames benötigt der langsamste 32,32 ms bei erlaubten 20 ms. 410 Tiefenprüfungen zählen zusammen 564.259 eingeschlossene Hintergrundpixel und 34.728.273 Magentapixel. Der inkrementelle Baumdurchlauf weicht zweimal vom vollständigen Durchlauf ab. |
| U19 · Karte | verfehlt | Alle sieben Darstellungsstufen gefunden, beide Bezugssystemwechsel rebasiert, 0 nichtendliche Pixel. Bahnfehler maximal 0,092 px, Positionsfehler des gerasterten Heimatmarkers 0,014 px bei 1 kpc und 0,019 px bei 30 kpc. 25,87 % der Frames überschreiten die Bildänderungsgrenze, erlaubt ist 1 %. Langsamster Frame 23,35 ms. |
| U20 · Teleskop | verfehlt | LOD im Zentrum 5 / 4 / 1. Der Trackingfehler bleibt in 1.801 von 1.801 erfassten Frames unter 0,577 px bei erlaubten 5 px. 97,76 % der primären Chunks bleiben erhalten. Die Framezeit erreicht 20,37 ms bei einem P99 von 6,54 ms und einem erlaubten Maximum von 20 ms. |
| U21 · Bezugswechsel | verfehlt | Bei sechs Wechseln gab es 0 TAA-Resets und 0 sofortige LOD-Wechsel. Bei einem Wechsel auf Thalassa lag der mittlere Bildschritt bei 4,82 × 10⁻⁷ Kanalstufen pro Pixel bei einem vorherigen Median von 0. Bewegung der anderen Körper maximal 0,02777 px bei erlaubten 0,05 px. |
| U22 · Budgets | verfehlt | Nacht-Himmelsebene 0,863 ms bei erlaubten 0,25 ms, Galaxie 1,099 ms bei 0,6 ms. Größtes Beleuchtungsdelta im P99 1,428 ms. Die beiden Beleuchtungsbudgets unterscheiden Frames nach der vom Auge aus sichtbaren Sonnenfläche. Zusätzliche GPU-Allokationen 105.393.088 Byte bei erlaubten 96.000.000. Gemessen wurden 24 Pipelines und 464.995.456 Byte Basiscache, gerundet 443,5 MiB. |
| U23 · Determinismus | bestanden | 5 Tests in Dev und Release. Beide Transfer-PNGs sind byteidentisch, mit 0 von 2.073.600 abweichenden Pixeln und maximaler Kanaldifferenz 0. 332 Beobachter-Blätter auf Stufe 0, primärer Lag-Anteil 0. |
| U24 · Vorhersage | bestanden | Alle 24 Posen erfüllen die Grenzen von 4.400 gewünschten residenten und 1.120 sichtbaren Blättern. Der Test gibt die Einzelmaxima nur bei Überschreitung aus. |
| U25 · Beauty | verfehlt | 32 PNGs einschließlich vier Bewegungspaaren vorhanden. Es liegen 0 von 3 Bewertungen zu je 14 Kriterien vor. Auch die Voraussetzung, dass U1–U24 bestehen, ist verfehlt. |
| U26 · Workspace | verfehlt | `check.ps1` erreicht nach Formatprüfung und Clippy die Workspace-Tests und endet mit 101. Der Integrationstest `universe_cli.rs:10` erwartet weiterhin die frühere Platzhaltermeldung `not built yet`. |

**Prüfungen.** `cargo fmt -p cp-app`, `cargo clippy --offline -p cp-app --all-targets -- -D warnings` und der Release-Build enden jeweils mit 0. Alle sechs Tests in `tests/universe.rs` bestehen, einschließlich des 600-Frame-Laufs. `cargo test --offline -p cp-app` endet wegen derselben veralteten CLI-Erwartung mit 101. Die vollständige E4-Abnahme endet entsprechend ihrem Bericht mit 1.

**Aufnahmeverfahren.** Feste Kameras verwenden den deterministischen Settle und 32 TAA-Frames. Bei bewegten Kameras spielt der Runner bis zu acht Sekunden Vorgeschichte mit 60 Hz ab, wartet am Ziel auf `is_settled()` und rendert dort 32 Frames. Die zusätzliche E3-Vorgabe für die letzten 24 bewegten Historienbilder sieht einen Renderframe pro zwei Stream-Schritte vor. Die öffentliche E4-Runtime koppelt beides in `UniverseScene::frame`. Für exakt diese 30-Hz-Historie braucht WP-U5 einen getrennten Stream-Schritt in `universe/frame.rs`. Die Kamerapaare selbst liegen jeweils 1/30 s auseinander.
