# check_imports.ps1 — PE import-table inspector for the rSynth zero-DLL goal.
#
# Usage:
#   powershell -ExecutionPolicy Bypass -File windows\check_imports.ps1 -ExePath target\x86_64-pc-windows-msvc\release\rSynth.exe
#
# Prints every DLL the executable imports and exits 1 if any forbidden
# runtime name appears (fluidsynth, glib, ogg, vorbis, sndfile, winpthread,
# MinGW, ...). The MSVC runtime (vcruntime140 etc.) is warned about, not
# failed: use -C target-feature=+crt-static for a strictly DLL-free build.
#
# Pure PowerShell + .NET — no dumpbin or VS developer prompt required.

param(
    [Parameter(Mandatory = $true)]
    [string]$ExePath,

    [string[]]$Forbid = @(
        'fluidsynth', 'glib', 'ogg', 'vorbis', 'sndfile', 'winpthread',
        'portaudio', 'gtk', 'msys', 'libgcc', 'libstdc', 'mfc', 'libeay', 'ssleay'
    ),

    [string[]]$Warn = @(
        'msvcp140', 'vcruntime140', 'ucrtbase', 'concrt140'
    )
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path -LiteralPath $ExePath)) {
    Write-Error "Executable not found: $ExePath"
    exit 2
}

$bytes = [System.IO.File]::ReadAllBytes($ExePath)

function Read-U16([byte[]]$data, [int]$offset) {
    return [BitConverter]::ToUInt16($data, $offset)
}

function Read-U32([byte[]]$data, [int]$offset) {
    return [BitConverter]::ToUInt32($data, $offset)
}

# --- DOS header -> NT headers ------------------------------------------------
$eLfanew = Read-U32 $bytes 0x3C
if ([System.Text.Encoding]::ASCII.GetString($bytes, $eLfanew, 4) -ne "PE`0`0") {
    Write-Error 'Not a PE file (missing PE signature)'
    exit 2
}

$coff = $eLfanew + 4
$sectionCount = Read-U16 $bytes ($coff + 6)
$optionalSize = Read-U16 $bytes ($coff + 16)
$optional = $coff + 20

$magic = Read-U16 $bytes $optional
if ($magic -ne 0x020B) {
    Write-Error "Expected PE32+ (x86_64), got magic 0x$($magic.ToString('X4'))"
    exit 2
}

# --- Import directory (data directory index 1) -------------------------------
# PE32+ optional header: data directories begin at offset 112; each is 8 bytes.
$importRva = Read-U32 $bytes ($optional + 112 + 8)
if ($importRva -eq 0) {
    Write-Host 'No import table found.'
    exit 0
}

$sectionsBase = $optional + $optionalSize

function Convert-RvaToOffset([uint32]$rva) {
    for ($i = 0; $i -lt $sectionCount; $i++) {
        $header = $sectionsBase + $i * 40
        $virtualSize   = Read-U32 $script:bytes ($header + 8)
        $virtualAddress = Read-U32 $script:bytes ($header + 12)
        $rawSize       = Read-U32 $script:bytes ($header + 16)
        $rawPointer    = Read-U32 $script:bytes ($header + 20)
        $span = [Math]::Max($virtualSize, $rawSize)
        if ($rva -ge $virtualAddress -and $rva -lt ($virtualAddress + $span)) {
            return $rawPointer + ($rva - $virtualAddress)
        }
    }
    return -1
}

# --- Walk IMAGE_IMPORT_DESCRIPTOR array (20 bytes, zero-terminated) ----------
$dllNames = @()
$offset = Convert-RvaToOffset $importRva
if ($offset -lt 0) {
    Write-Error 'Import table RVA does not map into any section'
    exit 2
}

while ($offset + 20 -le $bytes.Length) {
    $allZero = $true
    for ($i = 0; $i -lt 20; $i++) {
        if ($bytes[$offset + $i] -ne 0) { $allZero = $false; break }
    }
    if ($allZero) { break }

    $nameRva = Read-U32 $bytes ($offset + 12)
    $nameOffset = Convert-RvaToOffset $nameRva
    if ($nameOffset -lt 0) { break }

    $end = $nameOffset
    while ($end -lt $bytes.Length -and $bytes[$end] -ne 0) { $end++ }
    $dllNames += [System.Text.Encoding]::ASCII.GetString($bytes, $nameOffset, $end - $nameOffset)

    $offset += 20
}

Write-Host "PE import inspection: $ExePath"
Write-Host 'Imported DLLs:'
$dllNames | ForEach-Object { Write-Host "  $_" }

$failed = $false
foreach ($name in $dllNames) {
    $lower = $name.ToLowerInvariant()
    foreach ($needle in $Forbid) {
        if ($lower.Contains($needle)) {
            Write-Host "FAIL: '$name' contains forbidden runtime name '$needle'"
            $failed = $true
        }
    }
    foreach ($needle in $Warn) {
        if ($lower.Contains($needle)) {
            Write-Host "WARNING: '$name' is the MSVC runtime, not a Windows system DLL."
            Write-Host '         For a strictly DLL-free build use:'
            Write-Host '         $env:RUSTFLAGS="-C target-feature=+crt-static"'
        }
    }
}

if ($failed) {
    Write-Host 'RESULT: FAIL — external runtime dependencies detected.'
    exit 1
}
Write-Host 'RESULT: PASS — no forbidden external runtime DLLs.'
exit 0