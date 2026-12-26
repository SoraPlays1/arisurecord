# Builds a release into dist\, and with -Publish puts it on GitHub, where every copy of the app finds it.
# Before running it, raise the version in Cargo.toml.
param([switch]$Publish, [string]$Notes = 'dist\notes.md')
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

function Invoke-Checked([scriptblock]$Command) {
    & $Command
    if ($LASTEXITCODE -ne 0) { throw "Stopped, because this failed: $Command" }
}

$project = Invoke-Checked { cargo metadata --no-deps --format-version 1 } | ConvertFrom-Json
$version = $project.packages[0].version

if ($Publish) {
    # The details were written by an earlier run without -Publish, so what was tested is what goes out.
    $details = Get-Content dist\update.json -Raw | ConvertFrom-Json
    $hash = (Get-FileHash dist\Arisuviewer.exe -Algorithm SHA256).Hash
    if ($details.version -ne $version -or $details.sha256 -ne $hash) { throw 'dist\ is out of date. Run this without -Publish first.' }
    if (-not (Test-Path $Notes)) { throw "Write what is new in $Notes first." }
    if (git status --porcelain) { throw 'Commit your changes first.' }
    Invoke-Checked { git push origin main }
    # GitHub shows the release only once every file is there.
    Invoke-Checked { gh release create "v$version" dist\Arisuviewer.exe dist\update.json --repo SoraPlays1/arisuviewer --target main --title "Arisuviewer $version" --notes-file $Notes }
    return
}

Invoke-Checked { cargo test --lib }
Invoke-Checked { cargo build --release --locked --bin arisuviewer }
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item (Join-Path $project.target_directory 'release\arisuviewer.exe') dist\Arisuviewer.exe
$file = Get-Item dist\Arisuviewer.exe
$details = [ordered]@{ version = $version; size = $file.Length; sha256 = (Get-FileHash $file -Algorithm SHA256).Hash }
[IO.File]::WriteAllText("$PWD\dist\update.json", ($details | ConvertTo-Json))
"Arisuviewer $version is in dist\. Try it, then run this again with -Publish."
