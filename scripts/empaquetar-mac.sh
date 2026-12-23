#!/bin/sh
# Compila Caudal y deja la app lista en target/Caudal.app, y su instalador en
# target/Caudal-<versión>.dmg
#
# Sin más, la firma solo sirve en esta computadora. Para repartirla hacen falta una
# cuenta de Apple Developer y estas dos variables:
#   CAUDAL_FIRMA    "Developer ID Application: Nombre (EQUIPO)"
#   CAUDAL_NOTARIA  el perfil guardado con `xcrun notarytool store-credentials`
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
identity=${CAUDAL_FIRMA:--}
./scripts/incluir-pdftotext.sh "$app/Contents" "$identity"
minimum=$(cat "$app/Contents/Resources/macos-minimo.txt")
rm "$app/Contents/Resources/macos-minimo.txt"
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
  <key>LSMinimumSystemVersion</key><string>$minimum</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Para que puedas hablarle al asistente. Tu voz se convierte en texto en tu computadora y no se guarda.</string>
</dict>
</plist>
PLIST
if [ "$identity" = - ]; then
  codesign --force --sign - "$app"
else
  # Con la firma de verdad, macOS exige declarar el micrófono.
  entitlements=$(mktemp)
  cat > "$entitlements" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>com.apple.security.device.audio-input</key><true/></dict></plist>
PLIST
  codesign --force --options runtime --timestamp --entitlements "$entitlements" --sign "$identity" "$app"
  rm "$entitlements"
fi
codesign --verify --deep --strict "$app"

# El instalador: se abre y se arrastra a Aplicaciones.
disk=target/Caudal-$version.dmg
folder=$(mktemp -d)
cp -R "$app" "$folder/"
ln -s /Applications "$folder/Aplicaciones"
rm -f "$disk"
hdiutil create -quiet -volname Caudal -srcfolder "$folder" -format UDZO "$disk"
rm -rf "$folder"
if [ -n "${CAUDAL_NOTARIA:-}" ]; then
  codesign --force --timestamp --sign "$identity" "$disk"
  xcrun notarytool submit "$disk" --keychain-profile "$CAUDAL_NOTARIA" --wait
  xcrun stapler staple "$disk"
fi
echo "Lista: $app"
echo "Instalador: $disk"
