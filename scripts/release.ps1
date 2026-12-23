<#
.SYNOPSIS
  Builds a release into artifacts\v<version>. With -Publish, also puts it on GitHub.

.NOTES
  Bump the version in method-rs/Cargo.toml first: updaters only take a higher one.

  Method-v<version>.exe                   what Method's own updater downloads
  RobloxAltManager-v<version>-win-x64.zip what Alt Manager 1.x's updater downloads. That one needs the app
                                          to be called AltManager.exe, next to an AltManager.dll with
                                          the same version. The dll does nothing else.
#>
param([switch]$Publish, [string]$NotesFile)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Set-Location "$root\method-rs"
if ($Publish -and (git status --porcelain)) { throw 'Commit your changes first, so the release matches the code.' }

if ((Get-Content Cargo.toml -Raw) -notmatch '(?m)^version = "(\d+\.\d+\.\d+)"') { throw 'No version in Cargo.toml.' }
$version = $Matches[1]
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$root\method-rs\target" }
cargo build --release
if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }

$out = "$root\artifacts\v$version"
$pack = "$out\pack"
if (Test-Path $out) { Remove-Item $out -Recurse -Force }
New-Item $pack -ItemType Directory | Out-Null
$exe = "$out\Method-v$version.exe"
$zip = "$out\RobloxAltManager-v$version-win-x64.zip"
Copy-Item "$target\release\method.exe" $exe
Copy-Item $exe "$pack\AltManager.exe"
$code = "[assembly: System.Reflection.AssemblyVersion(""$version.0"")] class Version {}"
$csc = "$env:WINDIR\Microsoft.NET\Framework64\v4.0.30319\csc.exe"
Set-Content "$out\stub.cs" $code -Encoding UTF8
& $csc /nologo /target:library "/out:$pack\AltManager.dll" "$out\stub.cs"
if ($LASTEXITCODE -ne 0) { throw 'AltManager.dll was not made.' }
Compress-Archive "$pack\*" $zip
Remove-Item $pack, "$out\stub.cs" -Recurse -Force
Get-FileHash $exe, $zip -Algorithm SHA256 | Format-List Path, Hash

if ($Publish) {
    # The tag goes on this commit, so it has to be on GitHub already.
    $commit = git rev-parse HEAD
    $notes = if ($NotesFile) { '--notes-file', $NotesFile } else { , '--generate-notes' }
    gh release create "v$version" $exe $zip -R wiggins89585/RobloxAltManager --target $commit --title "v$version" @notes
    if ($LASTEXITCODE -ne 0) { throw 'The release was not published.' }
}
