# Cubeplanet – Gesamtplan: Spielkonzept, Engine-Neubau, Fahrplan

## Kontext

Cubeplanet ist heute ein Nachbau von Minecraft-Survival plus Create/Aeronautics auf **einem** Würfelplaneten: ~75 Maschinentypen, Fahrzeugphysik, Züge – aber kein Spielverlauf, keine Erze, kein Tech-Baum, keine Kreaturen, nur ein Planet. Die Review zeigte außerdem: Der Code ist auf genau einen Planeten und kleine Fabriken festgelegt (ein Riesenobjekt `Game`, absolute 32-Bit-Koordinaten im Renderer, jede Maschine wird jeden Takt voll berechnet).

**Dein Auftrag:** die gesamte Engine neu schreiben und zuerst ihre Grundsteine legen – so zukunftssicher wie möglich, auf **maximale Geschwindigkeit und maximale Schönheit** mit modernen Shadertechniken ausgelegt, mit allen Voxel-Techniken, die es erlauben, **ein ganzes Universum auf einmal zu sehen**, und mit Terrain, das sich auch auf einer einzelnen Planetenseite nicht wiederholt.

### Deine Entscheidungen
- **Engine-Neubau**, Altcode darf vollständig ersetzt werden.
- **Einzelspieler zuerst**, Koop später (Simulation deterministisch, vom Client getrennt).
- **Ein handgestaltetes Sonnensystem** (8 Körper), im Endgame erzeugte Nachbarsysteme.
- **Gefahren:** Wetter-Katastrophen, die töten, aber nichts zerstören; lebendige Tierwelt; lebensfeindliche Umgebungen. Erste Welten gemütlich, nach außen härter. Bosse später.
- **Später veröffentlichen:** fremde Grafiken nur als Platzhalter, eigene Inhalte austauschbar eingeplant.
- **Nur lokal arbeiten**, kein Push.

### Von mir gesetzt (bei der Freigabe widersprechbar)
- **Mindest-Hardware = dein Rechner:** GTX 1080, 1080p, 60 Bilder/s mit allen Effekten. Stärkere Karten bekommen Zusatzstufen.
- **1-Meter-Blöcke bleiben.** Kleinere Voxel kosten das Tausendfache an Speicher und passen nicht zum Blockbau.
- **Kompaktes Sonnensystem** (Mond ~120 km entfernt, Planeten einige tausend km auseinander), damit Nachbarwelten am Himmel als echte Körper zu sehen sind und Reisen Minuten dauern.
- **Rust + wgpu bleiben**, Vulkan als Hauptweg, DX12 als Ausweichweg.

---

# Teil A – Spielkonzept

### Leitidee
Du beginnst mit leeren Händen auf einer gemütlichen Würfelwelt. Jedes Zeitalter gibt dir **eine neue Energiequelle, eine neue Transportebene und eine neue Reichweite** – und automatisiert, was du im Zeitalter davor von Hand getan hast. Am Ende läuft ein Netz aus Fabriken über viele Welten, ohne dass du daneben stehst.

### Fünf Säulen
1. **Bauen ist Physik.** Masse, Schwerpunkt, Auftrieb und Schub zählen.
2. **Jedes Zeitalter spielt sich anders.**
3. **Planeten sind Charaktere:** eigene Gefahr, eigener Schlüsselrohstoff, eigene Tiere, andere Bauweise.
4. **Automatisierung wächst mit** – vom Wasserrad bis zum Standort, der ohne dich produziert.
5. **Gemütlich zuerst, härter weiter draußen.**

### Spielschleife

Vier ineinander liegende Schleifen. Jede endet damit, dass etwas **von allein läuft**, was vorher Handarbeit war – und genau dadurch entsteht der nächste Engpass.

**1. Momentschleife (30 Sekunden bis 5 Minuten)**
Fehlendes Teil sehen → Rohstoff holen → verarbeiten → einbauen → **sofort sichtbare Wirkung**.

**2. Sitzungsschleife (30 bis 90 Minuten)**
1. **Engpass wählen** – das Logbuch zeigt, was fehlt.
2. **Linie bauen**, die ihn löst.
3. **Linie läuft allein.**
4. **Überschuss fließt in Forschung** und schaltet einen Knoten im Tech-Baum frei.
5. **Neue Maschine oder Fähigkeit** verschiebt den Engpass: Transport, Energie oder ein Rohstoff, den es hier nicht gibt.

**3. Zeitalterschleife (5 bis 15 Stunden)**
Neue Energiequelle → neue Transportebene → **neue Reichweite** → Außenposten → automatisieren und anbinden → **Tor-Projekt** (Großbau als Meilenstein: Wasserrad, Dampfkessel, Generator, Rakete, Mondbasis, Warpkern) → nächstes Zeitalter.

**4. Planetenschleife (ab Raumfahrt)**
**Ankommen** → **Überleben** → **Zähmen** → **Automatisieren** → **Anbinden** → **Weiterziehen** (der Standort läuft per Fernsimulation weiter).

**Was die Schleife antreibt**
- **Logbuch:** erreichbare Tech-Knoten, laufendes Tor-Projekt, größter Engpass mit Durchsatz-Zahlen.
- **Senken für Überschuss:** Forschung, Tor-Projekte, Ausrüstung, Dekoration.
- **Rhythmus:** Tag/Nacht und Wetter zwingen kurz in den Schutzraum – dort plant und forscht man.
- **Kein Verlieren:** Die Fabrik geht nie kaputt. Beim Tod wacht man an der Basis auf; das Inventar wartet in einer Kiste am Unfallort.

**Die ersten Stunden**

| Zeit | Was passiert |
|---|---|
| 0–5 min | Feuerstein, Stöcke, Fasern; Faustkeil und Axt |
| 5–15 min | Unterstand, Lagerfeuer, erste Mahlzeit |
| 15–30 min | Lehm finden, Brennofen (erstes Tor-Projekt) |
| 30–60 min | Kupfer und Zinn, Bronze, bessere Werkzeuge |
| 1–2 h | Feld, Tier zähmen, Göpel treibt den ersten Mahlstein |
| 2–3 h | Wasserrad, Wellen, erstes Förderband |
| 3–5 h | Eisenlinie läuft automatisch; Dampfkessel als nächstes Tor |

### Die Spielfigur

**Wer du bist.** Eine Siedlerin oder ein Siedler: ein normal großer Mensch mit Arbeitsstiefeln und einer **Kraxe** auf dem Rücken (ein Tragegestell aus Holz). Die Kraxe wächst mit den Zeitaltern: Korb, Lederpack, Werkzeugtornister, später Module für Lebenserhaltung und Schub. Sie bleibt immer am Körper. Das Markenzeichen der Figur sind ihre Hände: Man sieht sie an Kanten, an Leitern und beim Tragen. Sie ist bewusst keine Minecraft-Figur.

**Aussehen (Owner-Vorschlag vom 29.11., angenommen).** Vorbild ist das Charakterblatt [`docs/img/kraxlerin-referenz.webp`](img/kraxlerin-referenz.webp), die Standardfigur „die Kraxlerin“:
- dunkelbraune Locken, hochgesteckt, und Sommersprossen; eine Narbe quer über dem Nasenrücken (aus dem Prolog);
- helles Leinenhemd mit gekrempelten Ärmeln, geschnürte Lederweste, braune Cargohose mit Umschlag, schwere Schnürstiefel;
- Gürtel mit Tasche, Seilrolle, Lederarmbänder;
- auf dem Rücken die hölzerne Kraxe mit Bündel, Seil und Blechbecher.

Übernommen werden Silhouette, Farben, Kleidungsteile, Kraxe und Gesichtsausdruck. Die Figur wird aber **stilisiert statt fotorealistisch** gebaut: natürliche Proportionen, vereinfachte Formen (Haare als wenige große Strähnen) und sichtbares Pixelkorn, damit sie in die Blockwelt passt. Weitere Aussehen (Siedler, andere Gesichter) kommen später als Auswahl dazu. Die Maße bleiben für alle gleich.

**Stil-Vorlage (29.11.):** [`docs/img/kraxlerin-stilisiert.webp`](img/kraxlerin-stilisiert.webp) ist das verbindliche Stilziel: handgemalte Flächen mit Pixelkorn, Haare in großen Locken, die Kraxe als geflochtener Korb im Holzgestell, das rote Tuch am Gürtel, Texturmuster für Leinen, Leder, Seil und Stoff. Für die Umsetzung gelten vier Regeln:
- **Pixeldichte:** Figuren bekommen 64 Pixel pro Meter, viermal so viel wie die Welt. Bei 16 Pixeln pro Meter wäre ihr Gesicht nur drei Pixel breit. Das Korn bleibt sichtbar, damit sie trotzdem zur Welt passt.
- **Kraxe:** Sie bleibt schmal genug, dass Körper und Kraxe zusammen in den Kasten von 0,5 m passen. Sonst ragt sie in engen Gängen, Türen und Leiterschächten durch die Wand.
- **Erkennbarkeit:** Das rote Tuch ist die Signaturfarbe, denn in Braun und Ocker verschwände sie vor Steppe, Erde und Fels. Im Koop unterscheiden sich Spieler über diese Farbe.
- **Pendelnde Teile:** Locken, Seil, Becher und Tuch pendeln beim Laufen mit. Das ist eine Ausbaustufe nach den Grund-Animationen.

**Umsetzung.** Die Figur kommt mit E8. Dafür braucht die Engine einen eigenen Teil für Figuren:
- Modell und Skelett;
- Animationen für Gehen, Rennen, Ducken, Kriechen, Hochstemmen, Überspringen, Hängen, Klettern, Schwimmen und Tragen;
- Hände, die beim Hochstemmen und Hängen genau an der Kante greifen;
- in der Ich-Sicht Arme und Hände, in der Schulterkamera der ganze Körper.

Wie Modell und Animationen entstehen (per Skript in Blender, mit einem 3D-Generator plus Nacharbeit oder als eigene Animationen), entscheidet der E8-Vertrag. Am meisten Arbeit machen gute Kletter- und Hochstemm-Animationen.

**Owner, 19.12.:** In das endgültige Modell soll viel Zeit fließen. Der erste 3D-Versuch (`docs/ideen/kraxlerin-3d.md`) dient nur als Orientierung, weil an ihm noch alles starr ist; Haare, Tuch, Seil, Gurte und Kraxe müssen sich bewegen.

**Maße.** 1,70 m groß, einen halben Block breit, Augen auf 1,55 m. Ein Block ist hüfthoch, eine Tür zwei Blöcke, ein bequemer Raum drei. Geduckt 1,25 m (durch 1,5 m hohe Durchgänge), kriechend 0,75 m (durch 1 m hohe Gänge und Fenster).

**Bewegen.**
- Gehen 4 m/s (ein flottes Spieltempo, gut 14 km/h), in einer Viertelsekunde auf Tempo, Stopp nach 33 cm. Rennen 6,5 m/s mit einer halben Sekunde Anlauf und knapp 1 m Bremsweg; auch beim Rennen lässt sie sich flink lenken. Keine Ausdauerleiste.
- Der Sprung ist ein kurzer Hüpfer von 0,5 m. Auf Blöcke kommt man **mit den Händen**: Sprungtaste vor einer Kante, und die Figur stemmt sich hoch (1 m in 0,35 s, im Lauf in 0,25 s). Halbstufen und Treppen geht sie ohne Taste.
- Zäune übersteigt sie. Mauern bis 2 m schafft sie mit Anspringen und Klimmzug; ihre Hände reichen auf der Heimat bis 2,40 m. Höhere Mauern brauchen Leiter, Gerüst oder Seil; auf Kiesel reichen die Hände im Anzug bis gut 3,2 m. Tiere klettern und springen nicht; für eine Weide reicht ein 1 m hoher Zaun.
- Sie kann an Kanten hängen, sich seitwärts hangeln und sich hinablassen; das verkürzt einen Sturz um 1,9 m. Absätze bis 1,9 m klettert sie kontrolliert hinunter, auch kriechend aus einem Fenster.
- Beim normalen Gehen bleibt sie stehen, wo du dich beim Hinunterfallen abrollen müsstest (auf der Heimat ab gut 2 m). Rennen oder Springen hebt das auf. Mit gedrückter Ducktaste hält sie an jeder Kante und kann sich 20 cm darüber lehnen, zum Brückenbauen.
- Schwere Dinge (Stamm, Kiste, Jungtier) trägt sie in beiden Armen mit 2,6 m/s. Ab den Fahrzeugen zieht sie Schlitten und Karren am Seil.
- Waten bremst, ab 1,36 m Wassertiefe schwimmt sie (1,8 m/s), getaucht wird in Blickrichtung. Aus dem Wasser zieht sie sich auf Kanten bis 1 m über der Oberfläche.

**Hoch hinaus bauen.** Statt sich hochzuhüpfen und Blöcke unter sich zu setzen, baut man von Anfang an **Stangengerüste** (billig aus Stöcken und Fasern; man setzt sie auch dorthin, wo man gerade steht, steigt hinein, klettert darin hinauf und hinunter und steht oben darauf), Leitern und Seile.

**Würfelkante.** Man geht einfach weiter. Auf den letzten 1,5 m neigt sich die Figur über den Grat, die Steilwand wird zum Boden, und nach weiteren 1,5 m steht sie aufrecht auf der neuen Seite. Vorwärts bleibt vorwärts. Wer auf dem Grat stehen bleibt, sieht in beide Welten. Geduckt hält die Kante fest. Ein Sprung über die Kante landet sanft auf der neuen Seite. Sprunghöhe und Tempo bleiben an der Kante gleich; weil die Schwerkraft dort schwächer ist, dauern Sprünge etwas länger und Stürze sind milder. Einen Boden, den man über die Kante hinaus baut, kann man auf der Heimat gut 60 m weit begehen (auf Kiesel 9 m); dann wird er zur Wand, und die Figur bleibt stehen.

**Stürze.** Es zählt die Aufprallgeschwindigkeit. Heimat: bis etwa 2 m nichts, bis 7,5 m abrollen, darüber verletzt, ab etwa 23 m tödlich. Ins tiefe Wasser (ab 1,5 m) darf man doppelt so schnell fallen. Nach dem Tod wacht man an der Basis auf; das Inventar wartet in einer Kiste am Unfallort, die Kraxe und die getragene Ausrüstung bleiben am Körper.

**Jede Welt im Körper** (auf einer Welt überall gleich, auch an Kanten und Ecken).

| Körper | Sprung | Gefühl |
|---|---|---|
| Heimat | 0,50 m | der Maßstab |
| Kiesel | 1,33 m im Anzug | 2,5 s in der Luft, Rennen wird zum Hüpfgang, 3-m-Mauern erreichbar, Stürze bis 13 m harmlos |
| Cinder | 0,81 m im Anzug | leicht und federnd, Sprints zum Bunker |
| Ignis | 0,48 m | fast wie auf der Heimat; gefährlich ist die Luft (Filter) |
| Thalassa | 0,53 m | Waten, Schwimmen, Tauchen |
| Glacia | 0,60 m im Anzug | Eis rutscht, bis man Steigeisen hat |
| Zephyr | 0,86 m | weite Sprünge, Sturm schiebt, geduckt weniger |
| Relikt | 0,60 m im Anzug | Ruinenklettern |
| Station | – | schweben, abstoßen (2,5 m/s), an Griffen entlanghangeln |

**Ausrüstung je Zeitalter** (verändert den Körper spürbar; schwere Ausrüstung senkt Sprung und Hochstemmen, der Inhalt der Kraxe wiegt nichts):
- Steinzeit: Kraxe, Stangengerüst, Strickleiter, Faserseil, Schlitten.
- Bronzezeit: Kletterhaken, Karren, Lasttiere. Reiten kommt später mit einem eigenen Vertragszusatz.
- Mechanik: Steigeisen, Wurfhaken, Taucherhelm.
- Dampf & Stahl: Gleiter, Fallschirm.
- Elektrizität: Seilwinde, Stirnlampe.
- Raumfahrt: Raumanzug (20 kg), Lebenserhaltung für die Kraxe, Magnetstiefel, Steuerdüsen.
- Interplanetar: Schutzanzug je Planet, Schubmodul für die Kraxe, Sicherungsleine.
- Interstellar: Exo-Rahmen, der das Gewicht der Ausrüstung trägt.

Alle Maße und Werte stehen in `player.toml` und lassen sich ohne Programmieren ändern. Der Vertrag dazu steht in `engine/docs/PHYSIK.md`, Abschnitt „Characters and items“.

### Geschichte (Owner, 29.11., Entwurf)

**Kern.** Der eigentliche Antrieb des Spiels ist die **Rückkehr nach Hause**, nicht bloß Automatisierung. Man baut keine Rakete, weil sie im Technologiebaum als Nächstes kommt, sondern weil man herausfinden will, was mit einem passiert ist. Irgendwann stellt sich die Frage, ob man überhaupt noch zurück will, nachdem man sich auf diesem Planeten eine eigene Zivilisation aufgebaut hat.

**Keine Amnesie.** Die Protagonistin weiß, wie eine moderne Zivilisation funktioniert. Ihr fehlen nur die Werkzeuge und die Infrastruktur, um diese Technik nachzubauen. Das erklärt, warum sie immer fortschrittlichere Maschinen entwickelt.

#### Prolog

**Szene 1: Die Flucht**
- Schwarzer Bildschirm. Schweres Atmen, Schritte auf metallischem Boden, in der Ferne Alarmsirenen.
- Die schwarze Vignette öffnet sich langsam: eine hochtechnologisierte Stadt im Regen, gewaltige Gebäude, futuristische Infrastruktur, künstliches Licht.
- Wir laufen, wohin, wissen wir nicht. Sie: „Scheiße … scheiße …“ Hinter uns werden Stimmen lauter: „Da vorne!“
- Schüsse fallen, Funken schlagen aus einer Wand. Ein Schuss trifft unser Bein. Sie: „ARGH!“
- Wir stürzen. Die Kamera schlägt seitlich auf, die Sicht verschwimmt, eine rote Vignette pulsiert im Takt des Herzschlags.
- Schwere Schritte kommen näher. Wir drehen uns auf den Rücken, eine undeutliche Gestalt steht über uns. Unbekannte Stimme: „Wir brauchen sie lebend.“
- Ein Schlag mit dem Gewehrkolben ins Gesicht. Schwarz.

**Szene 2: Das Labor**
- Ein gleichmäßiges elektronisches Piepen. Wir öffnen kurz die Augen: Kalte Deckenbeleuchtung zieht über uns hinweg, wir liegen auf einem rollenden Laborwagen, umgeben von Menschen in Schutzkleidung. Sie: „Wo … bin ich?“ Schwarz.
- Wir erwachen erneut. Unser Körper ist fixiert, durch eine Glasscheibe beobachten uns mehrere Personen. Stimme: „Die Vitalwerte stabilisieren sich.“ Sie: „Was macht ihr mit mir?!“ Schwarz.
- Ein letzter Erinnerungsfetzen: eine gewaltige Maschine, elektrische Entladungen, ein tiefes Brummen. Stimme: „Wir sind bereit.“ Zweite Stimme: „Und wenn sie es nicht überlebt?“ Stille.
- Ein greller weißer Lichtblitz. Alle Geräusche verstummen abrupt.

**Szene 3: Eine fremde Welt**
- Vogelgezwitscher, Wind in den Baumkronen, in der Nähe plätschert Wasser. Langsam öffnen wir die Augen.
- Wir liegen im Gras, Sonnenstrahlen fallen durch die Blätter. Keine Gebäude, keine Maschinen, keine Menschen.
- Wir betrachten unsere Hände, fassen uns an die Nase und versuchen aufzustehen. Sie: „Was zur Hölle …“ Wir schauen uns um. „Wo bin ich hier?“
- Die Kamera fährt langsam hinter die Figur, zum ersten Mal sehen wir sie vollständig.
- Die Steuerung wird freigegeben. Keine Questmarkierung, keine Erklärung. Nur die Natur.

#### Die Geschichte im Takt der Zeitalter

| Spielphase | Geschichte |
|---|---|
| Steinzeit | Überleben in einer unbekannten Welt |
| Mechanisierung | erste Hinweise auf frühere Bewohner |
| Dampfzeitalter | Entdeckung unerklärlicher Ruinen |
| Elektrifizierung | Empfang mysteriöser Funksignale |
| Raumfahrt | Entdeckung künstlicher Objekte im Sonnensystem |
| Interplanetare Industrie | Hinweise auf das Experiment |
| Interstellare Raumfahrt | Suche nach der ursprünglichen Heimat |

#### Kleine Details mit langfristiger Bedeutung

- Die Narbe auf der Nase bleibt das ganze Spiel über sichtbar.
- Die Schussverletzung ist beim Erwachen auf unerklärliche Weise verheilt.
- Die Maschine aus dem Labor hat ein eigenes Geräusch, das man viele Spielstunden später wiedererkennt.
- Auf anderen Planeten finden sich Symbole, die schon im Labor zu sehen waren.
- Die Musik des Prologs kehrt in späteren Schlüsselmomenten zurück.

#### Die Jäger

Gejagt wird sie von einer Art Polizei, eher einer staatlichen Organisation, die vielleicht sogar über dem Staat steht. Arbeitstitel: **das Direktorat**. Wie sie entkommen ist und was die Maschine mit ihr gemacht hat, erklärt sich erst im Verlauf der Geschichte.

#### Vorschläge des Leads dazu (noch offen)

- **Das Logbuch beginnt als ihr Tagebuch.** Am Anfang gibt es keine Markierungen und keine Erklärungen. Nach der ersten Nacht schreibt sie zum ersten Mal: was sie gesehen hat, was sie braucht und was sie bauen will. Daraus wird nach und nach das Logbuch mit Tech-Baum und Engpässen. Das Spiel führt so, ohne den stillen Anfang zu brechen.
- **Zwei Enden:** Das Sternentor führt am Ende in ihre alte Welt. Sie kann hindurchgehen oder bleiben, und das Endspiel geht in beiden Fällen weiter.
- **Die Würfelwelt verrät sich:** An der ersten Würfelkante merkt sie, dass diese Welt gebaut ist, passend zum Funksignal und den Ruinen der späteren Zeitalter.
- **Die Verfolgung wird spielbar und ist zugleich die Bewegungs-Lehrstunde** (4 bis 6 Minuten). Nach dem Öffnen der Vignette folgen sechs Stationen:
  1. Gänge mit Alarmlicht: Überspringen und Hochstemmen.
  2. Lüftungsschacht mit vorbeischwebender Drohne: Kriechen.
  3. Dächer im Regen über der Stadt: Hängen und Hinablassen.
  4. Sprung auf eine fahrende Schwebebahn: Mitfahren, bis der Strom ausfällt.
  5. Markt der Unterstadt, ihr Gesicht auf einem Fahndungsschild.
  6. Eine Brücke vor der riesigen Anlage mit dem glühenden Ring und dem Symbol. Dort fällt der Schuss, weiter wie im Prolog.

  Sie kämpft nicht. Wird man erwischt, geht es am letzten Punkt weiter. Der Schuss ist das feste Ende.
- **Kurze Zwischensequenzen im Spiel** (15 bis 60 Sekunden, überspringbar, meist spricht sie mit sich selbst):
  - erste Nacht: das Tagebuch am Lagerfeuer;
  - erste Würfelkante: Rückfahrt der Kamera auf den Würfel, „Das ist nicht natürlich.“;
  - Brennofen: Heimweh nach der Stadt;
  - Mechanik: ein Stein mit dem Symbol;
  - Dampf: die erste Ruine;
  - Strom: im Rauschen des ersten Funkgeräts das Brummen der Labormaschine;
  - Fernrohr: ein Objekt im Orbit, das sich zu ihr dreht;
  - erste Rakete und Eintrittsplasma;
  - Mondlandung: Heimat hängt als Würfel am Himmel;
  - interplanetar: Aufzeichnungen über das Experiment;
  - Sternentor: durch den Ring die Stadt im Regen, zurück oder bleiben.

  Dazu selten stille Momente, etwa ein Satz beim Sonnenaufgang.
- **Die Stadt am Ende betretbar:** Der Prolog-Schauplatz wird als echter Ort gebaut. Geht sie am Ende durch das Sternentor, kann man dort herumlaufen, Jahre später und vielleicht verändert.

#### Was die Geschichte von der Engine braucht

- **Ton:** Musik mit Übergängen und Leitmotiven, Raumklang (Schritte, Wind, Wasser, Vögel), wiedererkennbare Geräusche wie die Labormaschine und Stimmen. Ton ist in E0 bis E9 bisher nicht geplant; dafür gibt es jetzt E10 im Fahrplan.
- **Zwischensequenzen:** Kamerafahrten, Überblendungen und Vignetten, Herzschlag-Effekt, gesprochene Zeilen mit Untertiteln.
  - **Entscheidung 29.11.:** Sie laufen **in der Engine** und nicht als vorgerenderte Videos. So passt der Look, die Verfolgung bleibt spielbar, Änderungen kosten kein Neurendern, und die Stadt aus dem Prolog wird am Ende ein begehbarer Ort.
  - Gebraucht wird dafür ein Sequenz-System in E10: eine Zeitleiste für Kamerapfade, Animationen, Ton, Überblendungen und Untertitel. Die festen Kamerarouten aus E3 sind schon ein Anfang.
  - **Blender** dient für Vorvisualisierung, Storyboard und Teaser, die jetzt schon entstehen können, und für das Modell der Kraxlerin, das als glTF in die Engine kommt.
- **Figuren außer der Spielerin:** die Verfolger und das Laborpersonal in Schutzkleidung. Sie nutzen denselben Figuren-Teil wie die Kraxlerin (E8).
- **Der Prolog-Schauplatz:** eine Stadt im Regen und ein Labor. Gebaut wird beides aus Blöcken mit Leuchtflächen (E5) und Regen (E9), als eigener kleiner Ort vor Heimat.

#### Wie das ohne Filmteam geht (Lead, 29.11.)

Der Owner ist Regisseur, nicht Handwerker: Er entscheidet Geschichte, Stimmung und was gut ist. Die Agenten bauen, und die Menge an Material bleibt klein.
- **Die Stadt entsteht aus einem Generator, nicht von Hand.** Wie beim Gelände erzeugt ein Stadt-Generator Türme, Fassaden mit beleuchteten Fenstern, Leuchtschilder, Straßen und Brücken aus rund 30 bis 40 Blocksorten (Metall, Glas, Beton, Leuchtplatten). Deren Texturen kommen aus dem eigenen Texturgenerator.
- **Die meisten Figuren tragen Masken:** Verfolger mit Helm und Rüstung, Laborpersonal in Schutzanzügen. Ein Grundkörper und zwei Anzüge reichen, Gesichter braucht nur die Kraxlerin.
- **Vieles spielt in der Ich-Sicht:** die Verfolgung, das Aufwachen auf dem Laborwagen, verschwommene Sicht, Deckenlichter. Man sieht dabei nur Hände und Arme, und Dunkelheit, Regen, Unschärfe und schnelle Schnitte verbergen Details.
- **Bewegungen vor der Handykamera:** Der Owner spielt Klettern, Hochstemmen und Stürzen selbst vor, und ein Werkzeug macht daraus Animationen (Bewegungserfassung aus Video). Oder die Agenten bauen Animationen, die sich per Programm an Kanten und Hände anpassen.
- **Zwischensequenzen sind Dateien:** Die Agenten übersetzen das Drehbuch in Sequenz-Dateien. Der Owner sieht sich die Vorschau als Video an und sagt, was anders sein soll („langsamer“, „mehr Regen“). Bewertet wird wie bei den Schönheitsrunden: Richter beurteilen Tempo, Bildaufbau und Wirkung, ein Verbesserer setzt es um.
- **Ton im kleinen Umfang:** etwa 30 bis 50 Geräusche, aus freien Sammlungen mit passender Lizenz oder per Synthese erzeugt; drei bis vier Musikstücke; Stimmen vom Owner oder von Freunden mit einem guten Mikrofon, sonst Untertitel.
- **Reihenfolge:** Der Prolog wird erst am Ende poliert, wenn Engine und Spiel stehen. Bis dahin reichen das Drehbuch und, wer will, ein Storyboard.

### Zeitalter

| # | Zeitalter | Energie | Neue Transportebene | Schlüsselmaterial | Tor zum nächsten |
|---|---|---|---|---|---|
| 0 | Steinzeit | Muskelkraft, Feuer | Tragen, Schlitten | Feuerstein, Holz, Lehm | Brennofen, erstes Kupfer |
| 1 | Bronzezeit | Tierkraft (Göpel), Handkurbel | Karren, Lasttiere, Floß | Bronze, Keramik, Ackerbau | Wasserrad |
| 2 | Mechanik | Wasser, Wind | Förderbänder, Boote | Eisen, Messing | Dampfkessel |
| 3 | Dampf & Stahl | Dampf | Züge, Rohre, Luftschiffe, Flugzeuge | Stahl, Glas | Generator |
| 4 | Elektrizität | Strom | Stromnetz, Pakete, Autopilot-Routen | Kupferdraht, Silizium | Rakete im Orbit |
| 5 | Raumfahrt | Treibstoff, Solar | Frachtraketen mit Fahrplan | Titan, Aluminium | Mondbasis, die sich selbst versorgt |
| 6 | Interplanetar | Kernspaltung → Fusion | **Fusionstriebwerke**, Orbitalstationen, Massentreiber, Fern-Standorte | ein Schlüsselrohstoff je Planet (Deuterium von Thalassa, Helium von Zephyr als Fusionsbrennstoff) | Warpkern |
| 7 | Interstellar | Sternenenergie | **Warpantrieb** zu fremden Sternen, Baupläne + Bau-Drohnen | exotische Materie | offenes Endgame |

**Antriebe (Owner-Entscheidung vom 27.11.):** Zwischen den Planeten fliegt man mit Fusionstriebwerken, zu fremden Sternen erst ganz am Ende mit Warp. Sternentore gibt es nicht.

**Fortschritt:** sichtbarer Tech-Baum; Knoten kosten **Abgaben**, teils zusätzlich eine **Entdeckung** (Probe) oder **Leistung** (Flughöhe, Orbit).

### Sonnensystem (Arbeitstitel)
Auch die Sonne ist ein Würfel (Entscheidung vom 30.11.). Aus dem All sieht man einen glühenden, langsam rotierenden Würfel, am Himmel von Heimat ein kleines, helles Quadrat.

| Körper | Charakter | Gefahr (tötet, zerstört nichts) | Schutz | Schlüsselrohstoff | Stufe |
|---|---|---|---|---|---|
| **Heimat** | sechs Klimaseiten | nur Stimmungswetter | – | Kupfer, Zinn, Eisen, Kohle | gemütlich |
| **Kiesel** (Mond) | klein, luftlos | Vakuum | Raumanzug, dichte Räume | Titan, Silizium | ruhig |
| **Thalassa** | Ozeanwelt mit weiten, knietiefen Flachmeeren und tiefen Becken | **Riesige Gezeitenwellen wie in „Interstellar“** (hunderte Meter bis ~1 km hoch, von weitem wie Berge am Horizont, kommen in festem Rhythmus), Sturmfluten, Druck | Schiffe, U-Boote, abgedichtete Bunker, rechtzeitig abheben | Deuterium, Salze | mittel |
| **Glacia** | Eiswelt | **Schneestürme**, Kälte | Heizung, Schutzräume | Lithium, gefrorene Gase | mittel |
| **Zephyr** | schwebende Inseln | **Tornados**, Blitze | Verankerung, Flugkönnen | Helium, Wasserstoff | mittel |
| **Ignis** | Vulkanwelt | **Schwefelnebel, toxischer Regen** | Filter, überdachte Wege | Schwefel, Wolfram | hart |
| **Cinder** | sonnennah | **Sonneneruptionen**, **Meteoritenschauer** | Bunker, **Schildgeneratoren** | Sonnenenergie, seltene Metalle | sehr hart |
| **Relikt** | äußere Ruinenwelt | Strahlung, Meteoriten | Schilde | Warp-Technik aus den Ruinen | Endgame |

### Terrain ohne Wiederholung

Eine Seite der Heimat misst rund 41 × 41 km. Reines Rauschen sieht auf dieser Fläche überall gleich aus. Gelände entsteht deshalb **von groß nach klein**:

1. **Planet:** Entstehungsgeschichte (Alter, Vulkanismus, Wasseranteil, Einschläge) → Gebirgszüge, Becken, Küsten, über Würfelkanten hinweg passend.
2. **Seite = Klima.**
3. **Landschaft:** je Seite 12–20 benannte Landschaften mit eigener Geologie, Palette, Höhenprofil und eigenen Formen (Tafelberge, Karst, Fjorde, Dünenmeer). Zwei Landschaften teilen nie denselben Bausatz.
4. **Gewässernetz und Erosion:** einmal je Körper als Karte **berechnet** (Abfluss bis zum Meer, Erosion, Ablagerung) – Täler führen wirklich irgendwohin.
5. **Klima im Kleinen:** Temperatur, Feuchte, Höhe, Regenschatten bestimmen Biome und Übergänge.
6. **Wahrzeichen:** einmalige Großformen mit **Abstandsregel** – von jedem Punkt ist eines sichtbar, kein Typ zweimal in Sichtweite.
7. **Untergrund:** Schichten, Erzgänge und Höhlen folgen der Geologie der Landschaft.
8. **Kleinteile:** Wuchsvarianten, Findlinge, Bodenbewuchs; Texturen ohne Kachelmuster, Farbverlauf je Landschaft.

### Gefahren, Tiere, Später
- Jedes Ereignis hat **Vorwarnung, Dauer, Gegenmittel**; Bauten nehmen nie Schaden; Schutz durch Innenräume, Anzug, Kabine, Schildkuppel. Ereignisse dürfen der Fabrik nützen (Sturm treibt Windräder).
- Je Körper 3–5 Tierarten; Nutztiere liefern Zugkraft (Göpel). Raubtiere hält man mit Zaun, Licht, Feuer fern.
- **Später:** Bosse, Koop, eigene Grafiken, Handel.

### Optik statt Redstone (Owner-Idee vom 27.11.)

Signale und Logik laufen über **Licht** statt über eine magische Leitung.

- **Bausteine:**
  - Lichtquellen: Feuer, Lampe, Sonnenlicht über einen Spiegel.
  - Spiegel lenken um, halbdurchlässige Spiegel verzweigen, Linsen bündeln und erhöhen die Reichweite.
  - Farbfilter legen mehrere Kanäle in einen Strahl, Prismen trennen sie wieder.
  - Blenden sind Schalter (bewegt von Welle, Hebel oder Strom). Lichtsensoren wandeln Licht zurück in Kraft oder Strom.
  - Später Lichtleiter (Glasfaser) als Kabel durch Wände und Wetter.
- **Logik:** Zwei Blenden hintereinander ergeben UND, zwei Strahlen auf einem Sensor ODER, ein Strahl, der eine Blende schließt, NICHT. Ein Strahl im Spiegelkreis hält sich selbst und wird so zum Speicher.
- **Wetter als Gegenspieler:** Nebel, Schneesturm und Schwefelnebel schwächen Strahlen; Sonnenlicht gibt es nur am Tag.
- **Zeitalter:**
  - Brennglas zum Feuermachen in der Stein- oder Bronzezeit.
  - Bronzespiegel als Heliograph zwischen Außenposten in der Mechanik.
  - Glaslinsen, Fernrohr und Sternwarte mit Dampf & Stahl (Glas), Photozellen mit der Elektrizität.
  - Danach Laserverbindungen zwischen Planeten, Sonnenöfen auf Cinder und Weltraumteleskope.
- **Fernrohr:**
  - Gebaut aus Rohr, Objektiv und Okular; größere Linsen und längere Rohre zeigen mehr.
  - Man sieht die echte Welt. Die Engine wählt Detailstufen nach Pixelgröße, eine Ansicht mit kleinem Blickwinkel holt ferne Körper also von selbst genauer heran: echte Berge auf dem Mond, Wolken auf Thalassa.
  - Sterne sind echte Systeme an ihren echten Orten (Sternkatalog). Großzügiger als die Wirklichkeit: Große Teleskope zeigen auch Planeten anderer Sterne.
- **Nutzen im Spiel:** Entdeckungen für den Tech-Baum, zum Beispiel den Mond kartieren, Rohstoffe und Landeplätze auf Nachbarwelten finden, Gefahren kommen sehen und später Ziele für Warpflüge finden.
- **Technik:**
  - Strahlen laufen ganzzahlig über das Blockgitter (deterministisch, mehrspielertauglich) und werden nur neu berechnet, wenn sich ein Block auf ihrem Weg ändert.
  - Ein Fernrohr ist eine zweite Kamera mit eigener Brennweite. Deshalb muss schon die Detailstufen-Auswahl in E3 mehrere Ansichten mit eigener Brennweite unterstützen.

---

# Teil B – Engine-Neubau

## B1. Grundsätze

1. **Alles hat Detailstufen:** Geometrie, Simulation und Speicher – nichts kostet nach Gesamtgröße der Welt, nur nach dem, was sichtbar oder aktiv ist.
2. **Kein fest eingebauter Planet:** Körper, Systeme, Blöcke, Materialien sind Daten.
3. **Simulation ohne Fenster lauffähig und deterministisch;** der Client zeigt nur an (Grundlage für Koop und Wiederholungs-Aufzeichnungen).
4. **Die Grafikkarte entscheidet, was gezeichnet wird** (GPU-getrieben); der Bild-Thread wartet nie auf Erzeugung oder Speicher.
5. **Messbar von Anfang an:** Benchmarks, Zeitmessung je Bildschritt und Vergleichsbilder gehören zur Engine, nicht nachträglich dazu.
6. **Ein Voxel-Weg für alles:** Gelände, Bauwerke und bewegte Konstruktionen nutzen dasselbe Speicher-, Mesh- und Zeichenformat.

## B2. Aufbau

Neuer Ordner `engine/` als eigener Cargo-Workspace. Der Altcode bleibt unangetastet und spielbar (Git-Marke `prototyp-v0`) und dient als Steinbruch.

| Crate | Aufgabe |
|---|---|
| `cp-core` | Mathematik, IDs, Bezugssysteme (Galaxie → System → Körper → Chunk), fester Takt, deterministischer Zufall |
| `cp-jobs` | Aufgabensystem mit Prioritäten, Abbruch und Zeitbudgets |
| `cp-content` | Datenregister (Blöcke, Materialien, Körper) mit Text-Schlüsseln, Neuladen zur Laufzeit |
| `cp-voxel` | Chunk-Speicher, Änderungen, Detail-Pyramide, Abfragen (Strahl, Kollision) |
| `cp-worldgen` | Generator-Schnittstelle mit Detailstufen, Makro-Karten, Terrain-Pipeline |
| `cp-universe` | Körper, Bahnen, Rotation, Sternkatalog, Zeit |
| `cp-mesh` | Mesh-Erzeugung (binäres Greedy-Meshing → gepackte Quads) |
| `cp-stream` | Detailstufen-Auswahl, Nachladen, Cache, Upload-Budgets |
| `cp-render` | Renderer, Bildschritt-Graph, alle Shader |
| `cp-sim` | Simulationskern: Befehle, Takt, Spielerkörper, Schwerkraft |
| `cp-save` | Regionsdateien, Versionen, Migrationen |
| `cp-app` | Programm: Fenster, Eingabe, Debug-Anzeigen, Betrieb ohne Fenster |
| `cp-tools` | Fähigkeiten-Abfrage der Grafikkarte, Benchmark, Bildvergleich, Karten-Backen |

**Wird portiert** (reine, gut geprüfte Mathematik): Schwerkraft-Potential (`src/physics/mod.rs`), Bahn-Integration, Baum- und Höhlenformen (`src/world/generation/trees.rs`, `caves.rs`), Ideen aus `render/lod.rs`. **Wird nicht portiert:** `Game`, Maschinen, Speicherformat, Renderer.

## B3. Voxel-Techniken – Urteil

| Technik | Urteil | Grund |
|---|---|---|
| Erzeugte Basis + gespeicherte Änderungen | **übernehmen** | nur Änderungen kosten Speicher |
| Paletten-Chunks 32³, bitgepackt, einfarbige als ein Wert | **übernehmen** | tausende Blockzustände bei wenig Speicher |
| Detail-Pyramide aus echten Voxeln je Chunk | **übernehmen** | Bauwerke und Krater sind auf jeder Entfernung korrekt |
| Octree-Detailstufen je Körper nach Pixelgröße | **übernehmen** | gleiche Dreieckszahl vom Boden bis zum Orbit |
| Blockige Fernstufen (ein Mesh-Format überall) | **übernehmen** | ein Weg, kein Formwechsel an Bauwerken |
| Glatte Fernflächen (Marching Tetrahedra, Transvoxel) | verwerfen | zweite Pipeline, sichtbarer Formwechsel |
| Binäres Greedy-Meshing | **übernehmen** | Größenordnung 0,1 ms je Chunk |
| Gepackte Quads (8 Byte) + Vertex Pulling | **übernehmen** | rund 6-mal weniger Grafikspeicher als klassische Vertices |
| GPU-Culling (Sichtkegel, Rückseiten-Gruppen, Hi-Z-Verdeckung) + Multi-Draw-Indirect | **übernehmen** | CPU-Aufwand unabhängig von der Chunk-Zahl |
| Kamerarelative Koordinaten, 64-Bit-Bezugssysteme | **übernehmen** | millimetergenau auf jedem Körper |
| Umgekehrte Tiefe mit unendlicher Fernebene | **übernehmen** | ein Tiefenpuffer vom Block bis zum Nachbarplaneten |
| Logarithmische Tiefe, getrennte Fern-Durchgänge | verwerfen | unnötig mit umgekehrter Tiefe |
| Gebackene Makro-Karten je Würfelseite | **übernehmen** | speisen Generator, Fern-Schattierung, Fernschatten |
| Generator mit Detailstufen und Min/Max-Grenzen | **übernehmen** | leere und volle Bereiche werden übersprungen |
| Lichtvolumen (Himmel + farbiges Blocklicht) als 3D-Textur | **übernehmen** | weiches Licht in Höhlen für 0,2 ms |
| Belegungs-Clipmap auf der GPU | **übernehmen** | Regenverdeckung, Umgebungsverdeckung, Basis für Raytracing |
| Voxel-Raytracing für Schatten und indirektes Licht | später | Zusatzstufe für stärkere Karten |
| Alles per Raymarching (Teardown-Stil) | verwerfen | für texturierte 1-m-Blöcke auf der GTX 1080 langsamer |
| SVO / SVDAG als Hauptspeicher | verwerfen | Änderungen zu teuer |
| Brickmaps / 64-Trees | später | GPU-Struktur für die Raytracing-Stufe |
| Punkt-Darstellung ferner Körper unter 2 Pixel | **übernehmen** | darüber echte Geometrie aus den gröbsten Stufen |
| Randwände + geditherte Überblendung an Stufengrenzen | **übernehmen** | keine Risse, kein Aufploppen |
| Meshlets (Nanite-artig), Splats | verwerfen | brauchen Mesh-Shader bzw. passen nicht zu Blöcken |
| Regionsdateien, inhaltsadressierter Cache in Pack-Dateien | **übernehmen** | ersetzt die 87.000 Einzeldateien |
| CSG-Stempel für Großeingriffe (Krater) | später | Speicherformat sieht Operationen vor |

Geprüft: Die verwendete wgpu-Version 30.0.1 bietet Multi-Draw-Indirect (auch mit Zähler), Zeitstempel-Abfragen, 11/10-Bit-HDR-Ziele und BC-Kompression an. Was die GTX 1080 davon wirklich meldet, misst der erste Meilenstein.

## B4. Maßstabsleiter – das Universum auf einmal

| Entfernung | Darstellung |
|---|---|
| 0–300 m | exakte Blöcke, volle Texturen, Lichtvolumen, Detailpflanzen |
| bis zum Horizont | Detailstufen 1–11 desselben Voxel-Octrees; Fernflächen mit Farbe und Normalen aus den Makro-Karten beleuchtet |
| anderer Körper am Himmel | sein eigener Octree, nur die gröbsten Stufen; eigene Atmosphäre, Phasen, Finsternisse |
| Körper unter 2 Pixel | leuchtender Punkt mit korrekter Helligkeit |
| andere Sterne | Punkte aus dem Sternkatalog – jeder ist ein besuchbares System an seiner echten Position |

Übergänge sind stufenlos: Jeder Körper wählt seine Detailstufe nur nach Pixelgröße. Eine **Karten-Kamera** zoomt ohne Schnitt vom Block über Planet und System bis zur Galaxie.

## B5. Bild-Pipeline (moderne Shadertechniken)

Zielbudget auf der GTX 1080 bei 1080p: **13,4 ms** (74 Bilder/s); dynamische Auflösung hält 60.

| Schritt | Technik | Ziel |
|---|---|---|
| Sichtbarkeit | GPU-Culling, zweistufige Hi-Z-Verdeckung | 0,3 ms |
| G-Buffer | gepackte Quads, kompakt (Farbe, Normale + Rauheit, Material, Bewegung) | 2,0 ms |
| Schatten | 4 Kaskaden, weiche Kanten, Kontaktschatten; Fernschatten über die Höhenkarte | 2,5 ms |
| Licht | physikalisch basiert, Lichtvolumen, GTAO, Wolkenschatten | 2,0 ms |
| Atmosphäre | physikalische Streuung mit Tabellen, an die Würfelform angepasst, vom Boden bis in den Raum | 0,8 ms |
| Volumetrik | Froxel-Nebel mit Lichtschächten; trägt später Schneesturm und Schwefelnebel | 1,0 ms |
| Wolken | volumetrisch, Viertelauflösung, zeitlich rekonstruiert | 1,5 ms |
| Wasser | Wellen, Brechung, Spiegelung, Schaum, Kaustik | 1,0 ms |
| Spiegelungen | Screen-Space, halbe Auflösung | 0,8 ms |
| Nachbearbeitung | TAA mit optionaler Hochskalierung, Bloom, Auto-Belichtung, AgX-Tonemapping, Schärfen | 1,5 ms |

Dazu in späteren Grundsteinen: Nässe und Schneedecke je nach Himmelssicht, GPU-Partikel (Regen, Schnee), Gras und Blätter als Detail-Instanzen mit Wind. **Texturen:** eigener prozeduraler 16-Pixel-Satz als Standard (frei von fremden Rechten); die vorhandenen Platzhalter-Texturen sind zuschaltbar und als solche markiert.

### Weicher Distanz-Übergang (Owner-Idee, 5.12.)

Owner: „was auch ne Idee wäre: nen leichten Blur für den Distance-Fade.“ Der Übergang zwischen Detailstufen arbeitet mit einem Dithermuster, das TAA glättet; in Bewegung bleibt manchmal ein feines Rauschen.

- **Pflicht in E5:** Ein kleiner Nachbearbeitungsschritt zeichnet nur die Pixel im Übergangsband weich. Welche das sind, steht schon im G-Buffer (der Fade-Code aus E3). Der Rest des Bildes bleibt scharf; Ziel unter 0,2 ms.
- **Einstellung in E5:** Eine leichte Unschärfe weit entfernter Landschaft, gekoppelt an den Dunst der Atmosphäre. Sie ist abschaltbar, damit Panoramen auf Wunsch knackscharf bleiben.
  - Sie trifft nur das Gelände des Körpers, auf dem man steht, und wächst mit dem Dunstweg durch dessen eigene Luft.
  - Andere Planeten und Monde, die Sonne, Sterne, der Himmel und das Teleskopbild bleiben immer scharf (Owner: „die anderen Planeten dürfen dann nicht unscharf werden“). Pixel anderer Körper erkennt der Schritt am Körper-Index im G-Buffer.
- Der Übergangs-Weichzeichner darf schon in den E4-Schönheitsrunden kommen, wenn die Prüfer das Übergangsrauschen bemängeln. Die E2/E3-Bilder bleiben unberührt (eigener Renderer).

### Qualitätsstufen bis zur Spitzenklasse (Owner, 5.12.)

Owner: „bei E5 ist es mir besonders wichtig, dass wenn Leute ne RTX 500000 haben, dass die eben dann auch eine unglaubliche Grafik bekommen können.“

- Die GTX 1080 bleibt die verbindliche Untergrenze: das Budget oben gilt für die Stufe **Hoch** auf ihr.
- Nach oben gibt es **keine eingebaute Decke.** Jeder Bildschritt hat Qualitätsregler, und die Stufen **Ultra** und **Maximum** nutzen aus, was eine Karte kann. Die Engine schlägt die Stufe aus dem Fähigkeiten-Bericht vor (E0), der Spieler kann sie ändern.
- Auf Spitzenkarten:
  - **Raytracing**, sobald die Karte es kann: weiche Schatten von flächigen Lichtquellen, mehrfach gestreutes indirektes Licht, echte Spiegelungen.
  - Ein **Pfadverfolgungs-Modus** für Standbilder und Vergleichsbilder.
  - Volle Auflösung für Wolken, Nebel und Volumetrik, mehr Schattenkaskaden, größere Sichtweite und feinere Detailstufen, mehr Partikel und dichteres Gras.
- Die Stufen bleiben gleichwertig im Spiel: Wer weniger Grafik hat, sieht dieselbe Welt und hat keinen Nachteil.
- **Erstes Grafikmenü in E5** (Owner fragte am 5.12. danach):
  - im Spiel aufrufbar und mit Maus und Tastatur bedienbar, mit der eigenen Bitmap-Schrift der Engine;
  - Einträge: Stufe (Niedrig bis Maximum, Vorschlag aus dem Fähigkeiten-Bericht), Auflösungsskala und dynamische Auflösung, Bildrate und VSync, Sichtfeld, einzelne Schalter (Schatten, Umgebungsverdeckung, Volumetrik, Wolken, Dunst-Unschärfe, Raytracing, wenn vorhanden);
  - Änderungen greifen sofort, wo es geht, und werden in einer Einstellungsdatei gespeichert;
  - Hauptmenü, Tastenbelegung und Ton folgen später (E8, E10).
  - **Zweck vor Schmuck** (Owner: „wichtig, dass das nicht aussieht wie AI-Slop, sondern dass es seinen Sinn und Zweck erstmal erfüllt“). Das gilt für jede Oberfläche des Spiels:
    - eine schlichte Liste aus Labels, keine Erklärsätze (Owner: „nur als Label“): Name der Einstellung und aktueller Wert, die Kosten höchstens als knappes Kürzel (zum Beispiel „Schatten · Hoch · 2,5 ms“);
    - die Wirkung ist sofort im Bild hinter dem Menü zu sehen;
    - klare Schrift im eigenen Stil der Engine, ruhige Farben, gut lesbare Kontraste;
    - keine Zierverläufe, kein Glas- oder Glüheffekt, keine Emoji, keine verspielten Animationen, keine Werbesätze;
    - vollständig mit Tastatur bedienbar.
- **E5-Abnahme:** Vergleichsbilder je Stufe (Hoch, Ultra, Maximum) an denselben Kameras. Die oberste Stufe muss sichtbar deutlich besser aussehen. Ein Test zeigt, dass Raytracing nur gewählt wird, wenn die Karte es meldet.
- **Raytracing schon in E5, aber einstellbar (Owner, 6.12.):** Die GTX 1080 kann mit der jetzigen Grafikbibliothek keine Ray Queries, weder unter Vulkan noch unter DX12; auf ihr läuft also kein Raytracing unseres Renderers.
  - E5 darf die Raytracing-Stufe trotzdem schon bauen. Sie schaltet sich nur ein, wenn die Karte Ray Queries meldet; auf der GTX 1080 läuft der Rasterweg.
  - Alle Regler der Stufe (Strahlen je Pixel, Abprallungen, Entrauschen, Auflösung, Reichweite, Aktualisierung der Beschleunigungsstrukturen) stehen als Daten in der Einstellungsdatei und lassen sich ohne Programmieren anpassen.
  - Bis zur RTX-Karte wird geprüft, was ohne Raytracing-Karte prüfbar ist: der Aufbau der Beschleunigungsstrukturen auf der CPU und die Shader-Prüfung ohne GPU. Bildtests mit Raytracing gelten bis dahin als nicht messbar, nicht als bestanden.
  - Mit der RTX-Karte, voraussichtlich während E6, folgen Feinabstimmung und Abnahme der Stufe. Bis dahin skalieren die oberen Stufen zusätzlich mit klassischer Technik (mehr Schattenkaskaden, Spiegelungen im Bildraum, Volumennebel).

### Wolken und Nebel (Owner, 5.12.)

Owner: „wichtig wäre halt, dass die Wolken irgendwann die aktuellen ersetzen, weil die Wolken gerade mitwandern nach oben. Morgens Nebel z. B. an Sümpfen.“

- **Wolken sind Teil der Welt:** Sie hängen fest in der Atmosphäre und ziehen mit dem Wind. Sie haben eine Unter- und Obergrenze, man kann in sie hinein-, durch sie hindurch- und über sie hinwegfliegen, und aus dem Orbit sieht man die Wolkendecke. Sie werfen Schatten auf das Gelände.
- **Nebel:** Bodennebel und Morgennebel in Senken und Tälern, über Sümpfen, Flüssen und Seen. Er entsteht nach Tageszeit, Feuchte, Temperatur und Wind und löst sich auf, wenn die Sonne den Boden wärmt. Er nutzt das Volumetrik-Volumen (Froxel-Nebel).
- **Jeder Planet hat seinen eigenen Himmel.** E5 berechnet die Himmelsfarbe aus den Luftdaten des Körpers (Streuung und Absorption). Statt überall Heimats Blau sieht man dann zum Beispiel einen gelblich-schwefligen Himmel auf Ignis und einen blassen, kalten auf Glacia. In E7 bekommt jeder Planet eigene Wolken oder keine: Schneewolken auf Glacia, Schwefeldunst auf Ignis, Sturmwolken auf Zephyr, keine auf Kiesel und Cinder.
- **Übergang in E5:** Die bisherige Wolkenschicht wandert mit der Kamera nach oben. E5 bindet sie an eine feste Höhe in der Welt (eine flache, durchfliegbare Schicht), bis E7 sie durch die volumetrischen Wolken ersetzt.
- **E7-Abnahme** zusätzlich: Morgennebel über einem Sumpf, Flug durch eine Wolkendecke, Wolkendecke aus dem Orbit.

### Effekte (VFX), ergänzt am 28.11.

Ein eigenes Effekt-System kommt mit E9. Effekte sind Daten im Inhaltspaket, genau wie Blöcke, und alle Bilder dafür stammen aus dem eigenen prozeduralen Texturgenerator.

- **GPU-Partikel**, berechnet auf der Grafikkarte: Funken, Glut, Asche, Staub beim Graben, Spritzer beim Eintauchen, Regen und Schnee. Sie stoßen grob am Gelände an, werden von Sonne, Nebel und Blocklicht beleuchtet und können selbst leuchten (Lagerfeuer, Lava).
- **Rauch, Dampf und Feuer** als weiche, beleuchtete Partikel mit kleinen Bildfolgen: Lagerfeuer, Fackeln, Brennofen, Schornsteine, Dampfkessel und Dampfmaschinen.
- **Spuren und Bänder:** Raketenstrahl und Abgasfahne, Meteoritenschweif, verästelte Blitze mit Lichtblitz.
- **Lichtstrahlen** aus „Optik statt Redstone“: sichtbar in Nebel und Staub über das Volumetrik-Volumen, Farbfilter und Prismen färben sie.
- **Hitzeflimmern** über Feuer, Öfen, Lava und Triebwerken; eine Druckwelle beim Raketenstart.
- **Eintrittsplasma** (Owner-Idee vom 28.11.): Tritt ein Fahrzeug in eine Atmosphäre ein, glüht vor ihm eine Plasmahülle auf, mit leuchtendem Schweif, Funken und Hitzeflimmern. Ihr Licht färbt Fahrzeug, Wolken und Landschaft orange bis violett.
  - Wie stark es glüht, richtet sich nach Luftdichte und Tempo an den Flächen, die gegen den Fahrtwind stehen. Die Physik kennt diese Flächen schon (ihre Strömungsflächen), das Glühen sitzt also genau dort, wo das Fahrzeug die Luft trifft.
  - Weil das Sonnensystem kompakt ist, fliegt man langsamer als echte Raumkapseln. Deshalb ist die Optik auf unsere Geschwindigkeiten abgestimmt, und das Plasma ist beim Abstieg aus dem Orbit zu sehen.
  - Bauten nehmen dabei keinen Schaden.
  - Zum ersten Mal zu sehen ist es in E9 als Pflichtbild mit einer Testkapsel im Abstieg; im Spiel kommt es mit der Raumfahrt.
- **Schilde und Tore:** Schildkuppeln (Cinder), später der Sternentor-Effekt.
- **Bildschirm-Effekte:** unter Wasser, vereistes oder beschlagenes Visier, Schwefelnebel, Blendung bei Sonnenstürmen, Verletzung.
- **Wetter-Gefahren** nutzen dieselben Bausteine: Schneesturm und Schwefelnebel im Volumetrik-Volumen plus Partikel, Tornados als Wirbel aus Staub und herumfliegenden Teilchen (nur optisch, Bauten nehmen nie Schaden), Meteoritenschauer und Sonneneruptionen.
- Effekte sind rein optisch und laufen nur beim Spieler. Ausgelöst werden sie durch Ereignisse der Simulation (Landung, Maschine läuft, Rakete zündet). So sehen im Koop alle dasselbe, und die Simulation wird nicht belastet.
- **Budget:** Die Effekte teilen sich die 2,0 ms Reserve im Bildbudget mit der Benutzeroberfläche; wie viele Partikel es gibt, richtet sich nach der Grafikstufe.
- Jeder Spielschritt in Phase II bringt seine Effekte als Daten mit, zum Beispiel die Raketen in der Raumfahrt und die Schilde im Interplanetaren.

## B6. Geschwindigkeitsziele (werden gemessen, nicht versprochen)

- Abstiegsflug Orbit → Boden: P99 unter 16,6 ms, kein Einzelbild über 20 ms beim Nachladen.
- Mesh-Erzeugung im Schnitt unter 0,2 ms je Chunk, Gelände-Erzeugung unter 3 ms je Chunk.
- Blockänderung nach spätestens 2 Bildern sichtbar.
- Grafikspeicher unter 3 GB.
- Vergleich: nicht langsamer als der Prototyp auf derselben Strecke – bei deutlich mehr Bildqualität.

## B7. Zukunftssicherheit

- Spielstände von Anfang an mit Namens-Palette und Versions-Migrationen.
- Fähigkeiten der Grafikkarte werden beim Start ausgehandelt; Bildschritte sind austauschbar (Raytracing-Stufe später).
- Keine fremden Engine-Frameworks; schlanke eigene Schichten auf wgpu und winit.
- Kern-Crates ohne Windows-Abhängigkeit; Tests laufen auch ohne Grafikkarte.

---

# Teil C – Fahrplan

## Phase I – Engine-Grundsteine

Jeder Grundstein endet mit einem lauffähigen Programm und einer messbaren Abnahme.

| # | Grundstein | Abnahme |
|---|---|---|
| **E0** | Gerüst: Workspace, Kern-Typen, Aufgabensystem, Register, Fähigkeiten-Abfrage | Bericht der echten GTX-1080-Fähigkeiten; alle Prüfbefehle grün |
| **E1** | Voxel-Kern: Paletten-Chunks, Detail-Pyramide, Abfragen, Greedy-Mesher | Mesh identisch zur einfachen Vergleichslösung; Zeit je Chunk gemessen |
| **E2** | Renderer-Kern: Bildschritt-Graph, GPU-getriebene Voxel-Pipeline, G-Buffer, Debug-Ansichten, Zeitmessung | Testwelt mit mehreren tausend Chunks; Bild ohne Fenster als PNG |
| **E3** | Nachladen und Detailstufen: Octree, Aufgaben, Cache, Überblendung | nahtloser Flug vom Block in den Orbit eines 41-km-Würfels; Benchmark-Strecke |
| **E4** | Universum: mehrere Körper, Bahnen, Rotation, Sternkatalog, Karten-Kamera | auf der Heimat stehen, Mond und Planeten sehen; ohne Ladebild hinfliegen; Zoom bis zur Galaxie |
| **E5** | Licht und Atmosphäre: Schatten, Lichtvolumen, GTAO, Atmosphäre, HDR, TAA, Tonemapping; Qualitätsstufen bis zur Spitzenklasse (Raytracing, wenn vorhanden); erstes Grafikmenü; Wolkenschicht in fester Höhe | Vergleichsbilder (Mittag, Dämmerung, Nacht, Höhle, Orbit), dazu je Qualitätsstufe; Budget gemessen |
| **E6** | Terrain 2.0: Makro-Karten, Erosion, Landschaften, Wahrzeichen, Bäume und Höhlen; eigene Landschaft und eigenes Thema je Planet, Klimamodell mit Reglern und bewohnbarer Zone, ferne Sterne nach denselben Regeln (Entwurf in `docs/PLANETEN.md`) | Wiederholungstest besteht; Wahrzeichen-Abstandsregel als Test |
| **E7** | Wolken (in der Welt verankert, ersetzen die alte Schicht), Bodennebel und Morgennebel, Wasser, Volumetrik, Spiegelungen | Vergleichsbilder (Küste, Wasserfall, Gewitterhimmel, Planet aus dem Orbit, Morgennebel über einem Sumpf, Flug durch eine Wolkendecke) |
| **E8** | Simulationskern: Befehle, Takt, Spielerkörper, Kollision, Bauen/Abbauen, Speichern | laufen, graben, bauen auf allen sechs Seiten; Spielstand übersteht Neustart |
| **E9** | Wetter, Effekte und Detail: Effekt-System (Partikel, Rauch, Feuer, Lichtstrahlen, Hitzeflimmern, Bildschirm-Effekte), Nässe, Schnee, Gras mit Wind | Vergleichsbilder im Budget: Schneesturm, Regen, Lagerfeuer bei Nacht mit Rauch und Funken, Dampfmaschine, Lichtstrahl im Nebel, Wasserspritzer, Eintrittsplasma einer Testkapsel |
| **E10** | Ton und Musik: Raumklang, Musik mit Übergängen und Leitmotiven, Stimmen mit Untertiteln, Zwischensequenzen mit Kamerafahrten | Prolog-Szene 3 (Erwachen auf Heimat) mit Ton als Vorführung; Tonbudget gemessen |

## Phase II – Das Spiel auf der neuen Engine

1. **Baukasten:** Items, Rezepte und Maschinen als Daten; Netze (Kraft, Rohre, Strom, Logistik, Licht für Signale) als eigene Objekte mit räumlichem Index und Ruhezustand.
2. **Erste Spielschleife:** Zeitalter 0–2 auf der Heimat mit Tech-Baum, Logbuch, Tor-Projekten.
3. **Fabrik-Skalierung und Fernsimulation.**
4. **Wetter-Gefahren, Innenräume, Tiere.**
5. **Dampf und Strom.**
6. **Raumfahrt:** bewegte Konstruktionen mit Physik, Raketen, Mond.
7. **Planeten ausrollen**, dann **Interstellar**, dann **Veröffentlichungsreife**.

Die Create-Mechaniken des Prototyps kehren dabei als **eigene** Maschinen zurück, nicht als Kopie.

**Ehrliche Einordnung:** Phase I ist ein großes Stück Arbeit über viele Arbeitsgänge; Phase II dauert Jahre. Die Fehler des Prototyps behebe ich nicht mehr – sie werden zu Anforderungen und Tests der neuen Engine.

## Vorgemerkt aus dem Abgleich vom 6.12.2026

Ein Architektur- und Roadmap-Vorschlag vom 6.12. wurde Punkt für Punkt mit den Verträgen und dem Code abgeglichen.
Die Reihenfolge E0–E10 und P1–P4 bleibt. Vorgemerkt wird:

- **E6:** Klima, Wind, Temperatur, Atmosphäre, Wasser und Rohstoffe sind gemeinsame Körperdaten, die Welterzeugung,
  Bild, Physik und Maschinen gleich lesen (Regler aus `docs/PLANETEN.md`). Jeder Körper stellt eine eigene
  technische Aufgabe. Das Gelände lässt Platz für Wasser unter der Erde und Strömung über Würfelkanten.
- **E7, Wasser:** Vor dem Vertrag drei Entwürfe mit gemeinsamen Testszenarien und kleinen Prototypen (Kopplung der
  Wassermodelle, Thalassas Ereigniswellen, Leistung). Der Vertrag legt fest, welches Modell in jedem Bereich den
  Zustand besitzt, wie Wasser und Impuls über Grenzflüsse wandern und wie die Wasserbilanz geführt wird; was mit
  einem Block geschieht, der in eingeschlossenes Wasser gesetzt wird; Budgets für Rechenzeit, Speicher und Netz. Die
  gemeinsame Wasserabfrage erweitert den `FluidSampler` der Physik (`engine/docs/PHYSIK.md`) um Tiefe, Tick und
  mehrere Wasserflächen übereinander, statt eine zweite Schnittstelle einzuführen. Der Wasserlöser fällt unter die
  Determinismusregeln (`engine/docs/ARCHITEKTUR.md` §2.5). Thalassas Wellen folgen dem Takt aus `docs/PLANETEN.md`
  (je Seite alle 47 min, 150–400 m, jede sechste etwa 1 km, Nachbarseiten im Gegentakt); die genauen Werte legen
  Spieltests fest (Owner, 6.12.). Abnahmeszenarien: ruhender See, Flussumleitung, Damm und
  Öffnung, Blocksetzen im Wasser, Tunnel über mehrere Ebenen, Würfelkante, Boot, Wasserrad, Thalassa-Welle,
  Modellwechsel beim Nachladen, ferne Wasserkraft, Speichern und Laden, Wiederholung mit gleichen Eingaben,
  Leistung auf der GTX 1080.
- **P1:** zuerst Schritt 0, die sieben Ergänzungen an `cp-voxel` (noch nicht gebaut; vier ändern Signaturen).
  Das Physik-Labor (`cpe physics-lab`) bekommt ein Szenario-Format, eine Physik-Blase ohne Spielfigur und
  Messberichte für Regressionstests und Devlogs. Fahrzeuge an Würfelkanten werden in P1 gemessen, bevor eine Regel
  entschieden wird.
- **E8:** Die Fernsimulation bleibt ein exaktes Modell: Ferne Orte springen zum nächsten Ereignis, statt mit
  vereinfachten Bilanzen zu rechnen (`engine/docs/ARCHITEKTUR.md` §6). Tests prüfen, dass dabei nichts entsteht oder
  verschwindet, dass blockierte Anlagen stoppen und dass eine Anlage bei zwei Beobachtern genau einmal läuft. Stabile
  IDs auch für Maschinen, Verbindungen und Welten; ein Spielstand-Format mit Schema-Migrationen.
- **Phase II, vor Schritt 1 (Baukasten):** ein Vertrag für Energie und Stoffe: Einheiten und Vorzeichen; die Rollen
  Erzeuger, Verbraucher, Speicher und Umwandler; Wirkungsgrade, Verluste und Grenzen der Entnahme, die auf die
  Quelle zurückwirken (ein Wasserrad unter Last dreht langsamer); keine Energie aus Kreisläufen ohne äußere Quelle;
  Abnahme mit Mühle, Generator, Motor, Pumpe mit Höhenunterschied, blockiertem Ausgang, leerem Eingang, Überlast,
  Netztrennung und Speicherentladung. Wellen, Zahnräder und Getriebe arbeiten als Netz-Graph, nicht als
  kollidierende Zähne. Optik bekommt ein eigenes, reproduzierbares Signalmodell (Reichweite, Spiegelung,
  Unterbrechung, Verzögerung), bevor der erste Optik-Block kommt. Dünne Bauteile (Wellen, Lager, Rohre, Stoffe)
  bekommen Darstellung, Kollision, Detailstufen und Speicherform, bevor das Speicherformat für Konstruktionen
  feststeht.
- **Phase II, Schritt 2 (erste Spielschleife):** Abnahme ist ein spielbarer Ausschnitt auf Heimat: Holz und Stein
  sammeln, Werkzeuge bauen, einen Fluss umleiten, ein Wasserrad treibt über eine Welle die erste automatische
  Produktion; Ein- und Ausgänge sind sichtbar, Stillstände haben einen erkennbaren Grund, der Spielstand übersteht
  einen Neustart. Der Owner spielt ihn ohne Debug-Befehle. Vorbereitet wird er in einer abgetrennten Testwelt,
  sobald E8, P1, P2 und der Energievertrag stehen, also parallel zu E9 und E10 statt erst danach (Owner, 6.12.).
- **Wann die Verträge entstehen** (Owner, 6.12.): Simulationsstufen, Energie und Stoffe sowie das Spielstand-Format
  bekommen ihren Vertrag jeweils zum Start ihres Meilensteins, nicht während E4.
- **Später in Phase II:** Baupläne nach stabilen Konstruktionen (Auswahl, Drehen und Spiegeln mit festen Regeln,
  Vorschau mit Materialbedarf, keine kostenlose Vervielfältigung); Forschungsbaum und Zeitalter als Daten;
  Modding erst, wenn das Kernspiel steht.

