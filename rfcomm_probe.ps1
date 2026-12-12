# Probe RFCOMM (SPP) services of a paired BT device via WinRT (PS 5.1, no installs).
# Usage: powershell -ExecutionPolicy Bypass -File rfcomm_probe.ps1 [-Mac 2804C6DBA0D0]
param([string]$Mac = '2804C6DBA0D0')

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

$rfcommType = [Windows.Devices.Bluetooth.Rfcomm.RfcommDeviceService,Windows.Devices.Bluetooth,Rfcomm]
$diType = [Windows.Devices.Enumeration.DeviceInformation,Windows.Devices.Enumeration,ContentType=WindowsRuntime]
$dicType = [Windows.Devices.Enumeration.DeviceInformationCollection,Windows.Devices.Enumeration,ContentType=WindowsRuntime]

$uuids = [ordered]@{
    '0000079A-D102-11E1-9B23-00025B00A5A5' = 'ELNK / OPOv1 primary'
    '00001107-D102-11E1-9B23-00025B00A5A5' = 'OPOv1 fallback'
    '00001101-0000-1000-8000-00805F9B34FB' = 'plain SPP'
    'df21fe2c-2515-4fdb-8886-f12c4d67927c' = 'Fast Pair message stream'
}

foreach ($u in $uuids.Keys) {
    Write-Host "`n$u  ($($uuids[$u]))"
    $selector = $rfcommType::GetDeviceSelectorFromUuid([guid]$u)
    $infos = Await ($diType::FindAllAsync($selector)) $dicType
    $found = $false
    foreach ($i in $infos) {
        if ($i.Id.ToUpper().Contains($Mac.ToUpper())) {
            $found = $true
            Write-Host "  device: $($i.Id)"
            try {
                $svc = Await ($rfcommType::FromIdAsync($i.Id)) $rfcommType
                Write-Host "    connection_id: $($svc.ConnectionId)"
                Write-Host "    service_name : $($svc.ServiceName)"
            }
            catch { Write-Host "    FromIdAsync failed: $_" }
        }
    }
    if (-not $found) { Write-Host '  (no RFCOMM service for target MAC)' }
}