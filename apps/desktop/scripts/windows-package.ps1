# Read installer metadata without executing installer actions or registering either package.
param([Parameter(Mandatory)][string]$Bundle)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Get-SingleInstaller([string]$folder, [string]$pattern) {
    $items = @(Get-ChildItem -LiteralPath (Join-Path $Bundle $folder) -File -Filter $pattern)
    if ($items.Count -ne 1 -or !$items[0].Length) { throw "Expected one $pattern installer." }
    $items[0].FullName
}

$msi = Get-SingleInstaller 'msi' 'RChat_*_x64_en-US.msi'
$nsis = Get-SingleInstaller 'nsis' 'RChat_*_x64-setup.exe'
if ($env:WINDOWS_THUMBPRINT) {
    foreach ($path in @($msi, $nsis)) {
        $signature = Get-AuthenticodeSignature -LiteralPath $path
        if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Thumbprint -ne $env:WINDOWS_THUMBPRINT) {
            throw "Unexpected installer signature for $path."
        }
    }
}

# Scoop extracts the same executable from NSIS. List the archive without running it.
$files = & 7z l -slt -- $nsis
if ($LASTEXITCODE -ne 0 -or !($files -match '^Path = rchat\.exe$')) {
    throw 'Missing NSIS executable.'
}

$installer = New-Object -ComObject WindowsInstaller.Installer
$database = $installer.OpenDatabase($msi, 0)
function Get-MsiColumn([string]$table, [string]$column) {
    $query = 'SELECT `{0}` FROM `{1}`' -f $column, $table
    $view = $database.OpenView($query)
    try {
        $view.Execute()
        while ($row = $view.Fetch()) { $row.StringData(1) }
    } finally {
        $view.Close()
    }
}

$tables = @(Get-MsiColumn '_Tables' 'Name')
if (!(Get-MsiColumn 'File' 'FileName' | Where-Object { $_ -match '(^|\|)rchat\.exe$' })) {
    throw 'Missing MSI executable.'
}
if (!(Get-MsiColumn 'Shortcut' 'Name' | Where-Object { $_ -match '(^|\|)RChat$' })) {
    throw 'Missing MSI application shortcut.'
}
$keys = @(Get-MsiColumn 'Registry' 'Key')
if (!($keys -match '(^|\\)rchat\\shell\\open\\command$')) {
    throw 'Missing MSI URL handler.'
}
# WiX can represent a file association in the Extension table or as registry entries.
if (!($keys -match '(^|\\)\.rchat($|\\)') -and
    !($tables -contains 'Extension' -and @(Get-MsiColumn 'Extension' 'Extension') -contains 'rchat')) {
    throw 'Missing MSI settings file association.'
}
