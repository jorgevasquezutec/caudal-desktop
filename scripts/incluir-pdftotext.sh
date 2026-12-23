#!/bin/sh
# Copia pdftotext y sus bibliotecas dentro de una app de macOS, para que lea los
# PDF en una computadora sin Homebrew.
#   scripts/incluir-pdftotext.sh Caudal.app/Contents [identidad de firma]
set -eu
contents=$1
identity=${2:--}
program=$(command -v pdftotext) || { echo "Falta pdftotext: brew install poppler" >&2; exit 1; }
prefix=$(brew --prefix)
helpers=$contents/Helpers
frameworks=$contents/Frameworks
licenses=$contents/Resources/licencias
mkdir -p "$helpers" "$frameworks" "$licenses"

# Dónde está de verdad una biblioteca que otra nombra como @rpath o @loader_path.
locate() {
  case $1 in
    @*)
      name=${1##*/}
      for dir in "$(dirname "$2")" "$(dirname "$2")/../lib" "$prefix/lib" "$prefix"/opt/*/lib; do
        if [ -e "$dir/$name" ]; then realpath "$dir/$name"; return; fi
      done
      echo "No se encontró $1, que necesita $2" >&2
      return 1 ;;
    *) realpath "$1" ;;
  esac
}

# Cada paquete de Homebrew trae su licencia: viaja con él.
license() {
  package=${1#"$(realpath "$prefix")"/Cellar/}
  [ "$package" != "$1" ] || return 0
  version=${package#*/}
  package=${package%%/*}
  version=${version%%/*}
  [ ! -d "$licenses/$package-$version" ] || return 0
  mkdir "$licenses/$package-$version"
  find "$(realpath "$prefix")/Cellar/$package/$version" -maxdepth 1 -type f \
    \( -iname 'licen*' -o -iname 'copying*' -o -iname 'copyright*' \) -exec cp {} "$licenses/$package-$version/" \;
}

# original → copia; y lo mismo con cada biblioteca que necesita.
include() {
  original=$1
  copy=$2
  cp "$original" "$copy"
  chmod u+w "$copy"
  license "$original"
  otool -L "$copy" | tail -n +2 | awk '{print $1}' | grep -vE '^(/usr/lib|/System)/' | while read -r needed; do
    name=${needed##*/}
    [ "$name" != "${copy##*/}" ] || continue
    install_name_tool -change "$needed" "@executable_path/../Frameworks/$name" "$copy" 2>/dev/null
    [ -e "$frameworks/$name" ] || (include "$(locate "$needed" "$original")" "$frameworks/$name")
  done
  case $copy in *.dylib) install_name_tool -id "@executable_path/../Frameworks/${copy##*/}" "$copy" 2>/dev/null ;; esac
  sign "$copy"
}

sign() {
  if [ "$identity" = - ]; then
    codesign --force --sign - "$1" 2>/dev/null
  else
    codesign --force --options runtime --timestamp --sign "$identity" "$1"
  fi
}

include "$(realpath "$program")" "$helpers/pdftotext"
# Homebrew compila para el macOS en que está: en uno anterior no abriría.
otool -l "$helpers/pdftotext" | awk '/minos/ {print $2; exit}' > "$contents/Resources/macos-minimo.txt"
echo "pdftotext incluido, con $(ls "$frameworks" | wc -l | tr -d ' ') bibliotecas. Necesita macOS $(cat "$contents/Resources/macos-minimo.txt") o posterior."
