#!/bin/sh
# Собирает dist/Leko.app, dist/Nimi.app и dist/Pona.app. Выпуск для всех делает release.sh.
# Для иконок нужен Xcode 27 или новее: в них есть преломление.
set -eu
cd "$(dirname "$0")"

min_macos=13.0
export MACOSX_DEPLOYMENT_TARGET=$min_macos
cargo build --release -p leko -p nimi -p pona

# Номер растёт с каждой сборкой, чтобы обновление было видно в About. Записан до упаковки:
# после сбоя на полпути он не повторится у другой сборки.
build=$(($(cat build-number) + 1))
echo "$build" >build-number
version=0.1.$build

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# С подписью Developer ID разрешения macOS переживают замену приложения, и только с ней оно
# обновляется само: чужую подпись shelf/src/updates.rs не примет. Метку времени Apple просим лишь для
# выпуска: без сети она недоступна.
team=88VB25X5UW
identity=$(security find-identity -v -p codesigning | sed -n "s/.*) \([0-9A-F]\{40\}\) \"Developer ID Application: .*($team)\"/\1/p" | head -1)
if [ -n "$identity" ]; then
    sign="--sign $identity --options runtime --entitlements bundle.entitlements ${TIMESTAMP:---timestamp=none}"
else
    echo "Нет сертификата Developer ID: подпись локальная, обновляться такие приложения не будут." >&2
    sign="--sign -"
fi

bundle() {
    name=$1
    bin=$2
    # Формат, который приложение открывает и сохраняет. Ранг Alternate: программой по умолчанию
    # для чужих файлов оно себя не назначает.
    format=$3
    type=$4
    # Имя в русской macOS: в Dock, Finder и строке меню. Сам интерфейс пока английский.
    russian=$5
    # Второй формат есть только у Leko.
    also=${6:+"<string>$6</string>"}
    app="dist/$name.app"
    rm -rf "$app"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    cp "target/release/$bin" "$app/Contents/MacOS/$name"
    cp LICENSES/* "$app/Contents/Resources/"
    # Заметки живут только на этом Mac, ключ Google им не нужен.
    if [ "$name" = Pona ]; then
        :
    elif [ -f google-client.json ]; then
        install -m 644 google-client.json "$app/Contents/Resources/"
    else
        echo "Нет google-client.json: $name не сможет работать с Google." >&2
    fi
    # Пути полные: actool работает через общую фоновую службу, и рабочая папка у неё бывает чужая.
    xcrun actool "$PWD/icons/$name.icon" --compile "$PWD/$app/Contents/Resources" --app-icon "$name" \
        --platform macosx --minimum-deployment-target "$min_macos" \
        --output-partial-info-plist "$tmp/$bin.plist" >"$tmp/actool.log" || { cat "$tmp/actool.log"; exit 1; }
    cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>$name</string>
    <key>CFBundleDisplayName</key><string>$name</string>
    <key>CFBundleExecutable</key><string>$name</string>
    <key>CFBundleIdentifier</key><string>app.$bin.$name</string>
    <key>CFBundleIconFile</key><string>$name</string>
    <key>CFBundleIconName</key><string>$name</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$build</string>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>LSHasLocalizedDisplayName</key><true/>
    <key>LSMinimumSystemVersion</key><string>$min_macos</string>
    <key>CFBundleDocumentTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeName</key><string>$format</string>
            <key>CFBundleTypeRole</key><string>Editor</string>
            <key>LSHandlerRank</key><string>Alternate</string>
            <key>LSItemContentTypes</key>
            <array><string>$type</string>$also</array>
        </dict>
    </array>
    <key>NSAppleEventsUsageDescription</key>
    <string>$name asks Pages or Numbers to convert a copy of their files so it can open them.</string>
    <key>NSFileProviderDomainUsageDescription</key>
    <string>$name shows your documents in iCloud Drive and saves changes to the ones you open.</string>
    <key>NSHighResolutionCapable</key><true/>
    <key>NSPrincipalClass</key><string>NSApplication</string>
</dict>
</plist>
PLIST
    mkdir "$app/Contents/Resources/en.lproj" "$app/Contents/Resources/ru.lproj"
    cat >"$app/Contents/Resources/en.lproj/InfoPlist.strings" <<STRINGS
"CFBundleName" = "$name";
"CFBundleDisplayName" = "$name";
STRINGS
    cat >"$app/Contents/Resources/ru.lproj/InfoPlist.strings" <<STRINGS
"CFBundleName" = "$russian";
"CFBundleDisplayName" = "$russian";
"NSAppleEventsUsageDescription" = "$russian просит Pages или Numbers преобразовать копию файла, чтобы открыть её.";
"NSFileProviderDomainUsageDescription" = "$russian показывает ваши документы в iCloud Drive и сохраняет правки в тех, которые вы открыли.";
STRINGS
    plutil -lint -s "$app/Contents/Resources/"*.lproj/InfoPlist.strings
    # shellcheck disable=SC2086 -- в $sign несколько аргументов
    codesign --force $sign "$app"
    echo "$app $version"
}

bundle Leko leko "Spreadsheet" org.openxmlformats.spreadsheetml.sheet Леко public.comma-separated-values-text
bundle Nimi nimi "Word Document" org.openxmlformats.wordprocessingml.document Ними
bundle Pona pona "Markdown Document" net.daringfireball.markdown Пона
