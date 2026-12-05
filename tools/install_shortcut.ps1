# ショートカットから起動する AK Studio（%LOCALAPPDATA%\AK Studio\ak-studio.exe）を、
# ビルド済みの target\release\ak-studio.exe で置き換える。ビルドはしない
# （先に npm run tauri build -- --no-bundle を済ませておく）。
#
# 手順: 起動中なら止まって知らせる → 今の exe を target\ak-studio.exe.bak-<日付> に控える → 上書きで写す。
# 新しいファイルは作らず、今ある exe の上書きだけ。無ければ止まって知らせる。
#
# 文字化けしないように UTF-8（BOM つき）で保存する。
#
# 使い方（リポジトリのルートで）: powershell -File tools\install_shortcut.ps1

$ErrorActionPreference = 'Stop'

$root = Split-Path -Parent $PSScriptRoot
$built = Join-Path $root 'target\release\ak-studio.exe'
$installed = Join-Path $env:LOCALAPPDATA 'AK Studio\ak-studio.exe'

if (-not (Test-Path -LiteralPath $built)) {
    Write-Error "ビルドした exe が見つかりません: ${built}。先に npm run tauri build -- --no-bundle を実行してください"
    exit 1
}
if (-not (Test-Path -LiteralPath $installed)) {
    Write-Error "ショートカットの AK Studio が見つかりません: ${installed}。新しいファイルは作らないので、先に入れてください"
    exit 1
}

$running = Get-Process -Name 'ak-studio' -ErrorAction SilentlyContinue
if ($running) {
    Write-Error 'AK Studio が起動しています。閉じてからやり直してください'
    exit 1
}

$bak = Join-Path $root ('target\ak-studio.exe.bak-' + (Get-Date -Format 'yyyyMMdd'))
if (Test-Path -LiteralPath $bak) {
    # 同じ日の 2 回目: その日の前の版の控えを上書きしない
    Write-Host "今日の控えはもうあるので残します: ${bak}"
} else {
    Copy-Item -LiteralPath $installed -Destination $bak
    Write-Host "控えを残しました: ${bak}"
}

Copy-Item -LiteralPath $built -Destination $installed -Force
Write-Host "上書きしました: ${installed}"
