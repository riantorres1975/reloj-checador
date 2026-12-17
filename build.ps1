# Compila RelojChecador.exe con icono y datos de la empresa.
# Requisitos: Rust (rustup) y Node.js (para rcedit, que pone el icono en el .exe).
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"

cargo test --release
if ($LASTEXITCODE) { exit 1 }
cargo build --release
if ($LASTEXITCODE) { exit 1 }

# rcedit se descarga una sola vez en .herramientas (no se sube al repositorio).
$rcedit = ".herramientas\node_modules\rcedit\bin\rcedit-x64.exe"
if (-not (Test-Path $rcedit)) {
    New-Item -ItemType Directory -Force .herramientas | Out-Null
    npm install --prefix .herramientas --no-audit --no-fund rcedit | Out-Null
}

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target\release\reloj-checador.exe dist\RelojChecador.exe -Force
& $rcedit dist\RelojChecador.exe --set-icon assets\icono.ico `
    --set-file-version $version --set-product-version $version `
    --set-version-string ProductName "Reloj Checador" `
    --set-version-string FileDescription "Reloj Checador" `
    --set-version-string CompanyName "The Full Party" `
    --set-version-string LegalCopyright "The Full Party"
if ($LASTEXITCODE) { exit 1 }
Write-Host "Listo: dist\RelojChecador.exe (v$version)"
