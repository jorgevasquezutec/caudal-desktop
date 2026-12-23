#!/bin/sh
# Compila Caudal y deja la app lista en target/Caudal.app
set -eu
cd "$(dirname "$0")/.."

cargo build --release -p caudal-app
version=$(cargo pkgid -p caudal-app | sed 's/.*[#@]//')

app=target/Caudal.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp target/release/caudal "$app/Contents/MacOS/caudal"
cp crates/app/assets/icono.icns "$app/Contents/Resources/icono.icns"
cp LICENSE "$app/Contents/Resources/LICENSE"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Caudal</string>
  <key>CFBundleDisplayName</key><string>Caudal</string>
  <key>CFBundleIdentifier</key><string>app.caudal.escritorio</string>
  <key>CFBundleExecutable</key><string>caudal</string>
  <key>CFBundleIconFile</key><string>icono</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>CFBundleDevelopmentRegion</key><string>es</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.finance</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Para que puedas hablarle al asistente. Tu voz se convierte en texto en tu computadora y no se guarda.</string>
</dict>
</plist>
PLIST
# Firma local: sirve en esta computadora. Para repartir la app hace falta una
# firma de Apple Developer y su notarización.
codesign --force --sign - "$app"
echo "Lista: $app"
