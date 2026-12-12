# OCR a PNG screenshot via WinRT Windows.Media.Ocr (PS 5.1, offline, ru+en).
# Usage: powershell -ExecutionPolicy Bypass -File ocr.ps1 <image.png>
# Output lines: <x>|<y>|<w>|<h>|<text>   (word-level bounding boxes, screen pixels of the image)
param([Parameter(Mandatory = $true)][string]$Path)
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Runtime.WindowsRuntime

$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {
        $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and
        $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]

function Await($WinRtTask, $ResultType) {
    $asTask = $asTaskGeneric.MakeGenericMethod($ResultType)
    $netTask = $asTask.Invoke($null, @($WinRtTask))
    $netTask.Wait(-1) | Out-Null
    $netTask.Result
}

$storageFile = [Windows.Storage.StorageFile,Windows.Storage,ContentType=WindowsRuntime]
$fileAccess = [Windows.Storage.FileAccessMode,Windows.Storage,ContentType=WindowsRuntime]
$bitmaps = [Windows.Graphics.Imaging.BitmapDecoder,Windows.Graphics.Imaging,ContentType=WindowsRuntime]
$softBmp = [Windows.Graphics.Imaging.SoftwareBitmap,Windows.Graphics.Imaging,ContentType=WindowsRuntime]
$ocrType = [Windows.Media.Ocr.OcrEngine,Windows.Media.Ocr,ContentType=WindowsRuntime]
$ocrRes = [Windows.Media.Ocr.OcrResult,Windows.Media.Ocr,ContentType=WindowsRuntime]
$langType = [Windows.Globalization.Language,Windows.Globalization,ContentType=WindowsRuntime]

# OCR engine: prefer ru-RU, fallback to any available
$engine = $null
try {
    $ru = [Activator]::CreateInstance($langType, @('ru-RU'))
    $engine = $ocrType::TryCreateFromLanguage($ru)
}
catch { }
if (-not $engine) {
    $langs = $ocrType::GetAvailableRecognizerLanguages()
    foreach ($l in $langs) {
        if ($l.LanguageTag -like 'ru*') { $engine = $ocrType::TryCreateFromLanguage($l); break }
    }
}
if (-not $engine) { $engine = $ocrType::TryCreateFromUserPreferredLanguages() }
if (-not $engine) { throw 'No OCR recognizer available' }
Write-Host ("# engine: " + $engine.RecognizerLanguage.LanguageTag) -ErrorAction SilentlyContinue

$file = Await ($storageFile::GetFileFromPathAsync($Path)) $storageFile
$stream = Await ($file.OpenAsync($fileAccess::Read)) ([Windows.Storage.Streams.IRandomAccessStream,Windows.Storage.Streams,ContentType=WindowsRuntime])
$decoder = Await ($bitmaps::CreateAsync($stream)) $bitmaps
$bmp = Await ($decoder.GetSoftwareBitmapAsync()) $softBmp
$result = Await ($engine.RecognizeAsync($bmp)) $ocrRes

foreach ($line in $result.Lines) {
    foreach ($w in $line.Words) {
        $r = $w.BoundingRect
        Write-Output ("{0}|{1}|{2}|{3}|{4}" -f [int]$r.X, [int]$r.Y, [int]$r.Width, [int]$r.Height, $w.Text)
    }
}