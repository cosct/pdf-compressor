# Windows PowerShell 5.1. Extracted into NSIS's private temporary directory.
# No configuration/output cleanup, recursive directory deletion, image-name
# process killing, or execution of an old uninstaller is permitted here.
[CmdletBinding()]
param(
    [ValidateSet('Discover', 'Check', 'Stop', 'Wait', 'Prepare', 'Install', 'Uninstall')]
    [string] $Action,
    [string] $InstallDir,
    [string] $ResultFile,
    [string] $Version,
    [uint32] $ProcessId = 0,
    [switch] $RequireMarker,
    [switch] $WithLicense,
    [switch] $WithNotices
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$script:ProductName = 'PDF Compressor'
$script:Identifier = 'com.cosct.pdfcompressor'
$script:UninstallRoot = 'Software\Microsoft\Windows\CurrentVersion\Uninstall'
$script:MarkerName = '.pdf-compressor-install.json'
$script:OwnedNames = @('app.exe', 'binaries\pdf-compressor-cli.exe', 'LICENSE',
    'THIRD-PARTY-NOTICES.md', 'LICENSE-APACHE.txt', 'LICENSE-LUCIDE.txt', 'uninstall.exe')
$script:PathComparer = [StringComparer]::OrdinalIgnoreCase

function Resolve-InstallDirectory([string] $Path) {
    # Reject drive-relative, UNC/device, root, and Windows alias paths. The
    # installer is current-user and has no reason to install on a share.
    if ($Path -notmatch '^[A-Za-z]:[\\/]') { throw 'Use an absolute local installation directory.' }
    $Full = [IO.Path]::GetFullPath($Path).Replace('/', '\').TrimEnd('\')
    if ($Full.Length -le 3 -or $Full.Substring(3).IndexOfAny([char[]] ':*?"<>|') -ge 0) {
        throw 'The installation directory is not a safe application directory.'
    }
    foreach ($Part in $Full.Substring(3).Split('\')) {
        if ($Part.EndsWith(' ') -or $Part.EndsWith('.')) { throw 'Windows alias paths are not allowed.' }
    }
    foreach ($Folder in @('UserProfile', 'LocalApplicationData', 'ApplicationData',
            'DesktopDirectory', 'Programs', 'Windows', 'System', 'ProgramFiles', 'ProgramFilesX86')) {
        $Special = [Environment]::GetFolderPath($Folder)
        if ($Special -and $script:PathComparer.Equals($Full, $Special.TrimEnd('\'))) {
            throw 'Choose an application subdirectory, not a user or system data directory.'
        }
    }
    return $Full
}

function Assert-PlainPath([string] $Path) {
    # Check every existing ancestor, not just the last path component. Refuse
    # junctions and symlinks before any file or registry mutation.
    $Current = $Path
    while ($Current) {
        if (Test-Path -LiteralPath $Current) {
            $Item = Get-Item -LiteralPath $Current -Force
            if (($Item.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
                throw "Refusing a reparse-point installation path: $Current"
            }
        }
        $Parent = [IO.Directory]::GetParent($Current)
        if ($null -eq $Parent) { break }
        $Current = $Parent.FullName
    }
}

function Assert-InstallationFiles([string] $Full) {
    Assert-PlainPath $Full
    if ((Test-Path -LiteralPath $Full) -and -not (Test-Path -LiteralPath $Full -PathType Container)) {
        throw 'The installation directory is an existing file.'
    }
    $Binaries = Join-Path $Full 'binaries'
    Assert-PlainPath $Binaries
    if ((Test-Path -LiteralPath $Binaries) -and -not (Test-Path -LiteralPath $Binaries -PathType Container)) {
        throw 'The binaries directory is an existing file.'
    }
    foreach ($Name in @($script:OwnedNames) + @($script:MarkerName)) {
        $File = Join-Path $Full $Name
        Assert-PlainPath $File
        if (Test-Path -LiteralPath $File -PathType Container) {
            throw "Refusing to replace or delete a directory named $Name."
        }
    }
}

function Read-InstallMarker([string] $Full) {
    $File = Join-Path $Full $script:MarkerName
    if (-not (Test-Path -LiteralPath $File)) { return $null }
    Assert-PlainPath $File
    $Marker = [IO.File]::ReadAllText($File) | ConvertFrom-Json
    if ($Marker.Schema -ne 1 -or $Marker.Identifier -cne $script:Identifier -or
        -not $script:PathComparer.Equals([string] $Marker.InstallDir, $Full)) {
        throw 'The installation ownership marker does not match this directory.'
    }
    foreach ($Name in @($Marker.Files)) {
        if ($script:OwnedNames -notcontains $Name) { throw 'The ownership marker contains an unknown file.' }
    }
    foreach ($Name in @('app.exe', 'binaries\pdf-compressor-cli.exe', 'uninstall.exe')) {
        if (@($Marker.Files) -notcontains $Name) { throw 'The ownership marker is incomplete.' }
    }
    return $Marker
}

function Get-UninstallRecords {
    $Views = @([Microsoft.Win32.RegistryView]::Registry32)
    if ([Environment]::Is64BitOperatingSystem) { $Views += [Microsoft.Win32.RegistryView]::Registry64 }
    foreach ($View in $Views) {
        $Base = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::CurrentUser, $View)
        try {
            $Root = $Base.OpenSubKey($script:UninstallRoot, $false)
            if ($null -eq $Root) { continue }
            try {
                foreach ($Name in $Root.GetSubKeyNames()) {
                    $Key = $Root.OpenSubKey($Name, $false)
                    if ($null -eq $Key) { continue }
                    try {
                        $Values = @{ View = $View; Name = $Name }
                        foreach ($Value in @('DisplayName', 'Publisher', 'InstallLocation', 'DisplayIcon',
                                'UninstallString', 'PDFCompressorOwner')) {
                            $Values[$Value] = [string] $Key.GetValue($Value, '',
                                [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
                        }
                        [pscustomobject] $Values
                    } finally { $Key.Dispose() }
                }
            } finally { $Root.Dispose() }
        } finally { $Base.Dispose() }
    }
}

function Unquote-RegistryPath([string] $Path) {
    # Legacy Tauri NSIS installers wrote InstallLocation wrapped in one outer
    # pair of double quotes (e.g. "C:\Users\...\PDF Compressor"). Strictly
    # unwrap a single matched outer pair and reject unbalanced or embedded quotes
    # before handing the path to Resolve-InstallDirectory.
    if ([string]::IsNullOrEmpty($Path)) { return '' }
    if ($Path.Length -ge 2 -and $Path.StartsWith('"') -and $Path.EndsWith('"')) {
        $Inner = $Path.Substring(1, $Path.Length - 2)
        if ($Inner.Contains('"')) { throw 'Registry installation path contains invalid quotes.' }
        return $Inner
    }
    if ($Path.Contains('"')) { throw 'Registry installation path contains unbalanced quotes.' }
    return $Path
}

function Test-LegacyRecord($Record, [string] $Full) {
    # Discover names rather than guessing an old product/GUID uninstall key.
    # This intentionally does not adopt entries with incomplete/different
    # metadata; a real old installer baseline must verify those separately.
    try {
        if ($Record.DisplayName -cne $script:ProductName -or $Record.Publisher -cne 'cosct') { return $false }
        $InstallLocation = Resolve-InstallDirectory (Unquote-RegistryPath $Record.InstallLocation)
        if (-not $script:PathComparer.Equals($InstallLocation, $Full)) { return $false }
        Assert-InstallationFiles $Full
        $App = Join-Path $Full 'app.exe'
        $Uninstaller = Join-Path $Full 'uninstall.exe'
        if (-not [IO.File]::Exists($App) -or -not [IO.File]::Exists($Uninstaller)) { return $false }
        $Info = [Diagnostics.FileVersionInfo]::GetVersionInfo($App)
        if ($Info.ProductName -cne $script:ProductName -or $Info.CompanyName -cne 'cosct') { return $false }
        $Icons = @($App, "$App,0", ('"' + $App + '"'), ('"' + $App + '",0'))
        $Uninstallers = @($Uninstaller, ('"' + $Uninstaller + '"'))
        return ($Icons -contains $Record.DisplayIcon -and $Uninstallers -contains $Record.UninstallString)
    } catch { return $false }
}

function Test-OwnedRecord($Record, [string] $Full) {
    try {
        if ($Record.PDFCompressorOwner -cne $script:Identifier -or $Record.DisplayName -cne $script:ProductName) { return $false }
        $InstallLocation = Resolve-InstallDirectory (Unquote-RegistryPath $Record.InstallLocation)
        if (-not $script:PathComparer.Equals($InstallLocation, $Full)) { return $false }
        return ($null -ne (Read-InstallMarker $Full))
    } catch { return $false }
}

function Find-InstalledDirectory {
    $Paths = [Collections.Generic.HashSet[string]]::new($script:PathComparer)
    foreach ($Record in @(Get-UninstallRecords)) {
        try { $Full = Resolve-InstallDirectory (Unquote-RegistryPath $Record.InstallLocation) } catch { continue }
        if ((Test-OwnedRecord $Record $Full) -or (Test-LegacyRecord $Record $Full)) { [void] $Paths.Add($Full) }
    }
    if ($Paths.Count -gt 1) { throw 'Multiple validated installations exist; choose the intended directory explicitly.' }
    foreach ($Path in $Paths) { return $Path }
    return ''
}

function Assert-InstallOwnership([string] $Full, [switch] $RequireMarker) {
    Assert-InstallationFiles $Full
    $Marker = Read-InstallMarker $Full
    if ($RequireMarker -and $null -eq $Marker) { throw 'Refusing to uninstall a directory without our ownership marker.' }
    $Records = @(Get-UninstallRecords)
    foreach ($Record in $Records) {
        if ($Record.Name -ceq $script:Identifier -and
            -not (Test-OwnedRecord $Record $Full) -and -not (Test-LegacyRecord $Record $Full)) {
            throw 'The current-user uninstall registration belongs to a different installation.'
        }
    }
    if ($null -eq $Marker) {
        $Existing = @($script:OwnedNames | Where-Object { Test-Path -LiteralPath (Join-Path $Full $_) })
        $Legacy = @($Records | Where-Object { Test-LegacyRecord $_ $Full })
        if ($Existing.Count -gt 0 -and $Legacy.Count -eq 0) {
            throw 'Refusing to overwrite unowned files. No strictly validated old installation was found.'
        }
    }
    return $Marker
}

function Get-ShortcutPaths {
    foreach ($Folder in @('Programs', 'DesktopDirectory')) {
        Join-Path ([Environment]::GetFolderPath($Folder)) 'PDF Compressor.lnk'
    }
}

function Test-ShortcutTarget([string] $Path, [string] $App) {
    try {
        Assert-PlainPath $Path
        if (-not [IO.File]::Exists($Path)) { return $false }
        $Shell = New-Object -ComObject WScript.Shell
        try {
            $Link = $Shell.CreateShortcut($Path)
            try { return $script:PathComparer.Equals([IO.Path]::GetFullPath($Link.TargetPath), $App) }
            finally { [void] [Runtime.InteropServices.Marshal]::FinalReleaseComObject($Link) }
        } finally { [void] [Runtime.InteropServices.Marshal]::FinalReleaseComObject($Shell) }
    } catch {
        # A redirected, unreadable, or user-modified shortcut is not ours to
        # remove; it must not prevent removal of our own application files.
        return $false
    }
}

function Assert-IntegrationOwnership([string] $Full) {
    $App = Join-Path $Full 'app.exe'
    foreach ($Path in @(Get-ShortcutPaths)) {
        Assert-PlainPath $Path
        if ((Test-Path -LiteralPath $Path) -and -not (Test-ShortcutTarget $Path $App)) {
            throw "Refusing to overwrite an unrelated shortcut: $Path"
        }
    }
    $Menu = 'Software\Classes\SystemFileAssociations\.pdf\shell\PDFCompressor'
    $Base = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::CurrentUser,
        $(if ([Environment]::Is64BitOperatingSystem) { [Microsoft.Win32.RegistryView]::Registry64 }
          else { [Microsoft.Win32.RegistryView]::Registry32 }))
    try {
        $Key = $Base.OpenSubKey($Menu, $false)
        if ($null -ne $Key) {
            try {
                if ([string] $Key.GetValue('Icon', '') -ine "$App,0" -or
                    [string] $Key.GetValue('MUIVerb', '') -cne 'Compress with PDF Compressor') {
                    throw 'The Explorer submenu belongs to another installation.'
                }
                $Owner = [string] $Key.GetValue('PDFCompressorOwner', '')
                if ($Owner -and ($Owner -cne $script:Identifier -or
                        -not $script:PathComparer.Equals([string] $Key.GetValue('PDFCompressorInstallDir', ''), $Full))) {
                    throw 'The Explorer submenu ownership does not match this installation.'
                }
                $Cli = Join-Path $Full 'binaries\pdf-compressor-cli.exe'
                $Commands = @{ settings = ('"' + $Cli + '" quick "%1"')
                    maximum = ('"' + $Cli + '" quick --preset maximum "%1"')
                    fiveMb = ('"' + $Cli + '" quick --target-size 5MB "%1"') }
                foreach ($Verb in $Commands.Keys) {
                    $CommandKey = $Key.OpenSubKey("shell\$Verb\command", $false)
                    if ($null -ne $CommandKey) {
                        try {
                            if ([string] $CommandKey.GetValue('', '') -ine $Commands[$Verb]) {
                                throw 'Refusing to replace an altered Explorer command.'
                            }
                        } finally { $CommandKey.Dispose() }
                    } elseif (-not $Owner) { throw 'The unowned Explorer submenu is incomplete.' }
                }
            } finally { $Key.Dispose() }
        }
    } finally { $Base.Dispose() }
}

function Stop-VerifiedProcess([uint32] $Id, [string] $Full) {
    if ($Id -eq 0) { throw 'A nonzero decimal PID is required.' }
    if (-not ('PdfCompressor.SafeProcess' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
namespace PdfCompressor {
    public static class SafeProcess {
        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern IntPtr OpenProcess(uint access, bool inherit, uint id);
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        public static extern bool QueryFullProcessImageName(IntPtr handle, uint flags, StringBuilder name, ref uint size);
        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern bool TerminateProcess(IntPtr handle, uint code);
        [DllImport("kernel32.dll", SetLastError = true)]
        public static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);
        [DllImport("kernel32.dll")]
        public static extern bool CloseHandle(IntPtr handle);
    }
}
'@
    }
    # QUERY_LIMITED_INFORMATION | TERMINATE | SYNCHRONIZE. Keep this one
    # handle through query, comparison, termination and wait: no PID-reuse race.
    $Handle = [PdfCompressor.SafeProcess]::OpenProcess(0x00101001, $false, $Id)
    if ($Handle -eq [IntPtr]::Zero) {
        $Code = [Runtime.InteropServices.Marshal]::GetLastWin32Error()
        if ($Code -eq 87) { return } # The supplied process already exited.
        throw "Could not open the supplied process (Windows error $Code)."
    }
    try {
        if ([PdfCompressor.SafeProcess]::WaitForSingleObject($Handle, 0) -eq 0) { return }
        $Size = [uint32] 32768
        $Name = [Text.StringBuilder]::new([int] $Size)
        if (-not [PdfCompressor.SafeProcess]::QueryFullProcessImageName($Handle, 0, $Name, [ref] $Size)) {
            throw 'Could not verify the supplied process executable.'
        }
        $Actual = [IO.Path]::GetFullPath($Name.ToString())
        $Expected = Join-Path $Full 'app.exe'
        if (-not $script:PathComparer.Equals($Actual, $Expected)) {
            throw 'Refusing to stop a PID whose executable is not this installation\app.exe.'
        }
        if (-not [PdfCompressor.SafeProcess]::TerminateProcess($Handle, 0) -and
            [PdfCompressor.SafeProcess]::WaitForSingleObject($Handle, 0) -ne 0) {
            throw 'Could not stop the verified process.'
        }
        if ([PdfCompressor.SafeProcess]::WaitForSingleObject($Handle, 10000) -ne 0) {
            throw 'The verified process did not exit within ten seconds.'
        }
    } finally { [void] [PdfCompressor.SafeProcess]::CloseHandle($Handle) }
}

function Wait-PayloadUnlocked([string] $Full) {
    # Wait briefly for a self-updating app (e.g. legacy /UPDATE without /PID=)
    # to finish exiting and release its image mapping. Never kills processes.
    $Targets = @(
        (Join-Path $Full 'app.exe'),
        (Join-Path $Full 'binaries\pdf-compressor-cli.exe')
    )
    $Timer = [Diagnostics.Stopwatch]::StartNew()
    while ($true) {
        $Locked = $false
        foreach ($Target in $Targets) {
            if (-not [IO.File]::Exists($Target)) { continue }
            try {
                $Stream = [IO.File]::Open($Target, [IO.FileMode]::Open, [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
                $Stream.Dispose()
            } catch [IO.IOException], [UnauthorizedAccessException] {
                $Locked = $true
                break
            }
        }
        if (-not $Locked) { return }
        if ($Timer.ElapsedMilliseconds -ge 10000) {
            throw 'Could not acquire exclusive access to the application executables within ten seconds. Close PDF Compressor and its CLI, then run this installer again.'
        }
        Start-Sleep -Milliseconds 250
    }
}

function Write-InstallMarker([string] $Full, [string] $Release, [string[]] $PlannedFiles = @()) {
    $Files = if ($PlannedFiles.Count -gt 0) { @($PlannedFiles) }
        else { @($script:OwnedNames | Where-Object { [IO.File]::Exists((Join-Path $Full $_)) }) }
    $Marker = [ordered] @{ Schema = 1; Identifier = $script:Identifier; InstallDir = $Full
        Version = $Release; Files = $Files }
    $Path = Join-Path $Full $script:MarkerName
    $Temp = Join-Path $Full ('.pdf-compressor-' + [Guid]::NewGuid().ToString('N') + '.tmp')
    try {
        $Stream = [IO.File]::Open($Temp, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
        $Writer = [IO.StreamWriter]::new($Stream, [Text.UTF8Encoding]::new($false))
        try { $Writer.Write(($Marker | ConvertTo-Json)) } finally { $Writer.Dispose() }
        if ([IO.File]::Exists($Path)) { [IO.File]::Replace($Temp, $Path, $null) }
        else { [IO.File]::Move($Temp, $Path) }
    } finally { if ([IO.File]::Exists($Temp)) { [IO.File]::Delete($Temp) } }
}

function Install-Integration([string] $Full, [string] $Release) {
    [void] (Assert-InstallOwnership $Full)
    Assert-IntegrationOwnership $Full
    foreach ($Name in @('app.exe', 'binaries\pdf-compressor-cli.exe', 'uninstall.exe',
            'LICENSE-APACHE.txt', 'LICENSE-LUCIDE.txt')) {
        if (-not [IO.File]::Exists((Join-Path $Full $Name))) { throw "The installed payload is missing $Name." }
    }
    $App = Join-Path $Full 'app.exe'
    $Info = [Diagnostics.FileVersionInfo]::GetVersionInfo($App)
    if ($Info.ProductName -cne $script:ProductName -or $Info.CompanyName -cne 'cosct' -or
        $Info.ProductVersion -cne $Release) {
        throw 'The payload is missing the matching PDF Compressor native executable resources/version.'
    }
    Write-InstallMarker $Full $Release
    $Shell = New-Object -ComObject WScript.Shell
    try {
        foreach ($Path in @(Get-ShortcutPaths)) {
            [void] [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($Path))
            $Link = $Shell.CreateShortcut($Path)
            try {
                $Link.TargetPath = $App
                $Link.WorkingDirectory = $Full
                $Link.Description = $script:ProductName
                $Link.IconLocation = "$App,0"
                $Link.Save()
            } finally { [void] [Runtime.InteropServices.Marshal]::FinalReleaseComObject($Link) }
        }
    } finally { [void] [Runtime.InteropServices.Marshal]::FinalReleaseComObject($Shell) }
    $View = if ([Environment]::Is64BitOperatingSystem) { [Microsoft.Win32.RegistryView]::Registry64 }
        else { [Microsoft.Win32.RegistryView]::Registry32 }
    $Base = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::CurrentUser, $View)
    try {
        $Key = $Base.CreateSubKey($script:UninstallRoot + '\' + $script:Identifier)
        try {
            $Uninstaller = Join-Path $Full 'uninstall.exe'
            $Values = @{ DisplayName = $script:ProductName; DisplayVersion = $Release; Publisher = 'cosct'
                InstallLocation = $Full; DisplayIcon = "$App,0"; PDFCompressorOwner = $script:Identifier
                UninstallString = ('"' + $Uninstaller + '"'); QuietUninstallString = ('"' + $Uninstaller + '" /S')
                URLInfoAbout = 'https://github.com/cosct/pdf-compressor' }
            foreach ($Name in $Values.Keys) { $Key.SetValue($Name, $Values[$Name], [Microsoft.Win32.RegistryValueKind]::String) }
            $Key.SetValue('NoModify', 1, [Microsoft.Win32.RegistryValueKind]::DWord)
            $Key.SetValue('NoRepair', 1, [Microsoft.Win32.RegistryValueKind]::DWord)
            $Size = 0L
            foreach ($Name in $script:OwnedNames) {
                $File = Join-Path $Full $Name
                if ([IO.File]::Exists($File)) { $Size += (Get-Item -LiteralPath $File).Length }
            }
            $Key.SetValue('EstimatedSize', [int] [Math]::Min([Math]::Ceiling($Size / 1024.0), [int]::MaxValue),
                [Microsoft.Win32.RegistryValueKind]::DWord)
        } finally { $Key.Dispose() }
    } finally { $Base.Dispose() }
    # Only retire old entries that still pass the full, path-bound validation.
    # Never run their UninstallString or infer a GUID/product-name key.
    foreach ($Record in @(Get-UninstallRecords)) {
        if (($Record.Name -cne $script:Identifier -or $Record.View -ne $View) -and
            (Test-LegacyRecord $Record $Full)) {
            $Base = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::CurrentUser, $Record.View)
            try { $Base.DeleteSubKeyTree($script:UninstallRoot + '\' + $Record.Name, $false) }
            finally { $Base.Dispose() }
        }
    }
}

function Uninstall-OwnedFiles([string] $Full) {
    $Marker = Assert-InstallOwnership $Full -RequireMarker
    $App = Join-Path $Full 'app.exe'
    # Use a fixed allowlist, never paths read unchecked from a manifest. Remove
    # payload files first so that if app.exe/CLI is running, shortcuts, registry
    # uninstall entries, uninstall.exe, and the ownership marker stay intact for
    # retry. Check existence first so partial failed installs do not fail with
    # DirectoryNotFoundException when binaries\ was never created.
    foreach ($Name in $script:OwnedNames) {
        if ($Name -ceq 'uninstall.exe') { continue }
        if (@($Marker.Files) -contains $Name) {
            $Target = Join-Path $Full $Name
            if ([IO.File]::Exists($Target)) { [IO.File]::Delete($Target) }
        }
    }
    foreach ($Path in @(Get-ShortcutPaths)) {
        if ((Test-Path -LiteralPath $Path) -and (Test-ShortcutTarget $Path $App)) { [IO.File]::Delete($Path) }
    }
    foreach ($Record in @(Get-UninstallRecords)) {
        if ($Record.Name -ceq $script:Identifier -and (Test-OwnedRecord $Record $Full)) {
            $Base = [Microsoft.Win32.RegistryKey]::OpenBaseKey([Microsoft.Win32.RegistryHive]::CurrentUser, $Record.View)
            try { $Base.DeleteSubKeyTree($script:UninstallRoot + '\' + $script:Identifier, $false) }
            finally { $Base.Dispose() }
        }
    }
    if (@($Marker.Files) -contains 'uninstall.exe') {
        $Uninstaller = Join-Path $Full 'uninstall.exe'
        if ([IO.File]::Exists($Uninstaller)) { [IO.File]::Delete($Uninstaller) }
    }
    $MarkerPath = Join-Path $Full $script:MarkerName
    if ([IO.File]::Exists($MarkerPath)) { [IO.File]::Delete($MarkerPath) }
    foreach ($Dir in @((Join-Path $Full 'binaries'), $Full)) {
        if ([IO.Directory]::Exists($Dir)) {
            try { [IO.Directory]::Delete($Dir, $false) }
            catch [IO.IOException] { } # Nonempty directories/user additions stay.
        }
    }
}

# Dot-sourcing exposes pure validation/helpers to isolated Windows tests; it
# must never launch an installer operation as a side effect.
if ($MyInvocation.InvocationName -eq '.') { return }
try {
    if (-not $Action) { throw 'An installer action is required.' }
    if ($Action -eq 'Discover') {
        if (-not $ResultFile) { throw 'A private result file is required.' }
        [IO.File]::WriteAllText($ResultFile, ((Find-InstalledDirectory) + "`r`n"), [Text.UnicodeEncoding]::new($false, $false))
    } else {
        $Full = Resolve-InstallDirectory $InstallDir
        switch ($Action) {
            'Check' {
                [void] (Assert-InstallOwnership $Full -RequireMarker:$RequireMarker)
                if (-not $RequireMarker) { Assert-IntegrationOwnership $Full }
            }
            'Stop' { [void] (Assert-InstallOwnership $Full -RequireMarker:$RequireMarker); Stop-VerifiedProcess $ProcessId $Full }
            'Wait' {
                [void] (Assert-InstallOwnership $Full -RequireMarker:$RequireMarker)
                Wait-PayloadUnlocked $Full
            }
            'Prepare' {
                $Previous = Assert-InstallOwnership $Full
                Assert-IntegrationOwnership $Full
                $Planned = @('app.exe', 'binaries\pdf-compressor-cli.exe', 'uninstall.exe',
                    'LICENSE-APACHE.txt', 'LICENSE-LUCIDE.txt')
                if ($WithLicense) { $Planned += 'LICENSE' }
                if ($WithNotices) { $Planned += 'THIRD-PARTY-NOTICES.md' }
                if ($null -ne $Previous) { $Planned += @($Previous.Files) }
                else {
                    $Planned += @($script:OwnedNames | Where-Object { [IO.File]::Exists((Join-Path $Full $_)) })
                }
                [void] [IO.Directory]::CreateDirectory($Full)
                Write-InstallMarker $Full $Version @($Planned | Select-Object -Unique)
            }
            'Install' { Install-Integration $Full $Version }
            'Uninstall' { Uninstall-OwnedFiles $Full }
        }
    }
    exit 0
} catch {
    [Console]::Error.WriteLine('PDF Compressor installer: ' + $_.Exception.Message)
    exit 1
}
