param([ValidateRange(1,20)][int]$Intentos = 3)
$ErrorActionPreference = 'Stop'
Push-Location (Join-Path $PSScriptRoot '..')
try {
    cargo build --locked -p engine --example windows_probe
    if ($LASTEXITCODE) { throw 'Error al compilar windows_probe' }
    $metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    $Exe = Join-Path $metadata.target_directory 'debug/examples/windows_probe.exe'
} finally { Pop-Location }
$ErrorActionPreference = 'Stop'
if (-not ('NuiProbe' -as [type])) {
    Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class NuiProbe {
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string cls, string title);
    [DllImport("user32.dll")]
    static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")]
    static extern bool IsWindowVisible(IntPtr hwnd);
    public static string State(uint id) {
        IntPtr h = IntPtr.Zero;
        while ((h = FindWindowEx(IntPtr.Zero, h, null, "NUI Windows probe")) != IntPtr.Zero) {
            uint pid;
            GetWindowThreadProcessId(h, out pid);
            if (pid == id) {
                return IsWindowVisible(h) ? "visible" : "oculta";
            }
        }
        return "ausente";
    }
}
'@
}
$failed = $false
foreach ($i in 1..$Intentos) {
    $info = [Diagnostics.ProcessStartInfo]::new($Exe)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $process = [Diagnostics.Process]::Start($info)
    try {
        $output = $process.StandardOutput.ReadToEndAsync()
        do {
            Start-Sleep -Milliseconds 100
            $state = [NuiProbe]::State($process.Id)
        } until ($state -eq 'visible' -or $process.HasExited -or $timer.ElapsedMilliseconds -ge 90000)
        Write-Output "Intento $i - $state ($($timer.ElapsedMilliseconds) ms)"
        if ($state -eq 'visible') { Start-Sleep -Milliseconds 1000 }
        if ($state -ne 'visible') { $failed = $true }
        if (!$process.HasExited) {
            if (!$process.CloseMainWindow() -or !$process.WaitForExit(15000)) {
                Write-Output "No se pudo cerrar la ventana de prueba normalmente"
                $failed = $true
                $process.Kill()
            }
        }
        $result = $output.GetAwaiter().GetResult()
        $process.WaitForExit()
        Write-Output $result
        Write-Output "Salida $($process.ExitCode)"
        if ($result -notmatch 'HWND OK' -or $result -notmatch 'storage_dir = Ok' -or $result -notmatch 'on_frame' -or
            $result -notmatch 'presented=true' -or $process.ExitCode -ne 0) {
            $failed = $true
        }
    } finally {
        if (!$process.HasExited) { $process.Kill() }
        $process.Dispose()
    }
}
if ($failed) { throw 'Fallo en almacenamiento, ventana, primer cuadro o cierre. Revisar la salida.' }
