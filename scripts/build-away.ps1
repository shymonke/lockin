# Run from any folder. Needs Rust stable, Windows SDK/C++ tools or the upstream GNU toolchain.
param([string]$SourceConfig, [string]$OutputZip, [switch]$ReuseBuild)
$ErrorActionPreference='Stop'
Push-Location (Join-Path $PSScriptRoot '..')
try {
 if ((rustc -vV | Out-String) -match 'windows-msvc' -and !(Get-Command rc.exe -EA SilentlyContinue)) {
    $sdk=Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Windows Kits\10\bin'
    $rc=Get-ChildItem $sdk -Filter rc.exe -File -Recurse | Where-Object { $_.FullName -match '\\x64\\rc\.exe$' } | Sort-Object FullName -Descending | Select-Object -First 1
    if(!$rc){throw 'Install the Windows SDK and Visual C++ Build Tools.'}
    $env:Path=$rc.DirectoryName+';'+$env:Path
 }
 $cfg=@(); if($SourceConfig){$cfg=@('--config',$SourceConfig)}
 if(!$ReuseBuild){
    & cargo @cfg build --locked --profile fast
    if ($LASTEXITCODE -ne 0) { throw "Cargo build failed." }
 }
 $target=if($env:CARGO_TARGET_DIR){$env:CARGO_TARGET_DIR}else{'target'}
 $exe=Join-Path $target 'fast\lockin.exe'
 $test=Start-Process -FilePath $exe -ArgumentList '--self-test-away' -PassThru -Wait -WindowStyle Hidden
 if ($test.ExitCode -ne 0){throw "Camera-free smoke test failed."}
 $out=Join-Path ([IO.Path]::GetTempPath()) ('LockIn-Away-package-'+[guid]::NewGuid())
 New-Item -ItemType Directory -Path $out -ErrorAction Stop | Out-Null
 Copy-Item $exe,LICENSE,THIRD_PARTY_NOTICES.md,FORK-QUICKSTART.md -Destination $out
 $models=New-Item -ItemType Directory (Join-Path $out 'models')
 Copy-Item -Path 'models\NOTICE.md','models\LICENSE*' -Destination $models.FullName
 $fonts=New-Item -ItemType Directory (Join-Path $out 'assets/fonts') -Force
 Copy-Item 'assets/fonts/PHOSPHOR-LICENSE.txt' -Destination $fonts.FullName
 $lic=New-Item -ItemType Directory (Join-Path $out 'licenses')
 $meta=& cargo @cfg metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
 if($LASTEXITCODE -ne 0 -or !$meta.packages){throw 'Could not resolve license metadata.'}
 foreach ($pkg in $meta.packages){
    $dir=Split-Path $pkg.manifest_path
    $texts=@(Get-ChildItem $dir -File | Where-Object { $_.Name -match '^(LICENSE|LICENCE|COPYING|NOTICE|UNLICENSE)' })
    if($pkg.name -eq 'epaint_default_fonts'){$texts+=@(Get-ChildItem (Join-Path $dir 'fonts') -Filter '*.txt' -File)}
    if($texts){$d=New-Item -ItemType Directory (Join-Path $lic.FullName ($pkg.name+'-'+$pkg.version)); $texts | Copy-Item -Destination $d.FullName}
 }
 if(!$OutputZip){$OutputZip=Join-Path (Split-Path -Parent (Get-Location).Path) ('LockIn-Away-Windows-x64-'+(Get-Date -Format yyyyMMdd-HHmmss)+'.zip')}
 if(Test-Path -LiteralPath $OutputZip){throw "Won't replace existing ZIP: $OutputZip"}
 Compress-Archive -Path "$out\*" -DestinationPath $OutputZip
 Write-Host "Extract and open lockin.exe: $OutputZip"
} finally { Pop-Location }
