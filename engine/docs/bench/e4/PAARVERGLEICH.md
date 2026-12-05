# E4 · Zeitvergleich in einem Prozess

Jede Zeile enthält vier vollständige Fahrten auf derselben GTX 1080 mit Vulkan und Treiber 582.53. Die erste und vierte Fahrt verwenden den jeweiligen Referenzstand, die beiden mittleren Fahrten den reparierten Stand. Der Treiber ruft für jede Fahrt den regulären CLI-Einstieg auf. Die Aufrufe verwenden dieselbe Auflösung und dieselben Routeneinstellungen. Dadurch liegen sowohl die erste als auch die zweite reparierte Fahrt zeitlich neben einer Referenzfahrt. Die absoluten E4-Grenzen werden weiterhin im Abnahmebericht bewertet.

## E3 mit inaktivem Universum

Referenz `d4f65059` nach L15. Die Filmreihe `flight` umfasst pro Lauf 14.712 Frames, `descent` 9.646. Die Sichtbarkeitskosten enthalten beim HiZ-Flug die Tiefenpyramide und die Verdeckungsprüfung. Einheiten durchgehend Millisekunden.

| Route und Kennwert | Referenz 1 | Reparatur 1 | Reparatur 2 | Referenz 2 |
|---|---:|---:|---:|---:|
| Flug, Framezeit P50 / P99 / Max | 5,672 / 6,560 / 7,253 | 5,422 / 6,675 / 7,187 | 5,389 / 6,732 / 7,228 | 5,355 / 6,791 / 7,400 |
| Flug, Selektion P50 / P99 | 0,0401 / 0,4551 | 0,0419 / 0,4503 | 0,0408 / 0,4637 | 0,0421 / 0,4585 |
| Flug, Items und Uploads P50 / P99 | 0,0476 / 0,7366 | 0,0455 / 0,7332 | 0,0453 / 0,7326 | 0,0454 / 0,7275 |
| Abstieg, Framezeit P50 / P99 / Max | 5,911 / 6,635 / 7,079 | 5,921 / 6,597 / 7,173 | 5,975 / 6,619 / 6,910 | 6,041 / 6,637 / 8,075 |
| Abstieg, größte Verspätung | 0,499 | 0,502 | 0,174 | 0,429 |
| Flug mit HiZ, Framezeit P50 / P99 / Max | 5,436 / 6,801 / 7,207 | 5,533 / 7,116 / 7,553 | 5,410 / 6,854 / 7,268 | 5,505 / 7,010 / 7,512 |
| Flug mit HiZ, Sichtbarkeit P50 / P99 | 0,1400 / 0,1817 | 0,1381 / 0,1734 | 0,1384 / 0,1766 | 0,1399 / 0,1786 |

Die Rohdaten dieser Wiederholungen und die jeweiligen vollständigen A-Gate-Ergebnisse sind unter `engine/target/u11-baseline/a-gates/paired/<route>/paired.json` miteinander verknüpft. `pair/run.ps1` erzeugt diese Dateien erneut aus einer lokalen Referenz und dem aktuellen Worktree.
