#!/bin/sh
# Compila Caudal y deja un paquete para Debian y Ubuntu en target/caudal_<versión>_<arquitectura>.deb
# Funciona en el sistema en que se arma y en los posteriores: ármalo en el más antiguo que quieras cubrir.
set -eu
cd "$(dirname "$0")/.."

cargo build --release -p caudal-app
version=$(cargo pkgid -p caudal-app | sed 's/.*[#@]//')
arch=$(dpkg --print-architecture)
id=app.caudal.escritorio

folder=$(mktemp -d)
trap 'rm -rf "$folder"' EXIT
root=$folder/caudal
install -Dm755 target/release/caudal "$root/usr/bin/caudal"
strip "$root/usr/bin/caudal"
install -Dm644 crates/app/assets/icono.svg "$root/usr/share/icons/hicolor/scalable/apps/$id.svg"
install -Dm644 LICENSE "$root/usr/share/doc/caudal/copyright"
mkdir -p "$root/usr/share/applications" "$root/DEBIAN" "$folder/debian"
cat > "$root/usr/share/applications/$id.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Caudal
Comment=Finanzas personales en tu computadora
Exec=caudal
Icon=$id
Categories=Office;Finance;
StartupNotify=true
DESKTOP

# Las bibliotecas que usa salen del propio programa.
printf 'Source: caudal\n\nPackage: caudal\nArchitecture: any\n' > "$folder/debian/control"
libraries=$(cd "$folder" && dpkg-shlibdeps -O caudal/usr/bin/caudal 2>/dev/null | sed 's/^shlibs:Depends=//')
cat > "$root/DEBIAN/control" <<CONTROL
Package: caudal
Version: $version
Architecture: $arch
Maintainer: Caudal <https://github.com/jorgevasquezutec/caudal-desktop>
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: $libraries, poppler-utils
Section: misc
Priority: optional
Homepage: https://github.com/jorgevasquezutec/caudal-desktop
Description: Finanzas personales para Perú, en tu computadora
 Lee los avisos de tu banco, tus estados de cuenta y tus recibos, y arma tus
 ingresos y gastos. Tus datos no salen de tu computadora.
CONTROL
package=target/caudal_${version}_$arch.deb
dpkg-deb --root-owner-group --build "$root" "$package" > /dev/null
echo "Listo: $package"
echo "Para instalarlo: sudo apt install ./$package"
