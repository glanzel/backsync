# Fertiges Binary

`backsync-linux-x86_64` ist der Release-Build für Linux auf x86_64
(Version 0.2.0). Das Binary ist dynamisch gegen die üblichen Systembibliotheken
gelinkt (GTK 3, WebKitGTK 4.1, Ayatana AppIndicator). Auf sehr alten
Distributionen lieber selbst bauen.

## Installieren

```bash
chmod +x backsync-linux-x86_64
./backsync-linux-x86_64 install
```

Das richtet `~/.local/bin/backsync`, Menüeintrag, Tray-Autostart, Symbol und
die Zeitpläne für den aktuellen Benutzer ein. Mit `--no-start` wird das Tray
nach der Installation nicht sofort gestartet.

## Prüfsumme

```bash
sha256sum -c SHA256SUMS
```
