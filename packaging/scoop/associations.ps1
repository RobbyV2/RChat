# Embedded in the standalone Scoop manifest. Offer choices in Default apps without
# writing UserChoice or taking over a URL scheme. The global install has no single user.
& {
    param([bool]$Remove)
    if ($global) { return }
    $exe = Join-Path (Split-Path -Parent $dir) 'current\rchat.exe'
    if (-not $Remove -and -not (Test-Path -LiteralPath $exe -PathType Leaf)) { return }

    $user = [Microsoft.Win32.Registry]::CurrentUser
    $class = 'Software\Classes\RChat.Scoop'
    $cap = 'Software\RChat\Scoop\Capabilities'
    $open = '"{0}" "%1"' -f $exe
    $icon = '"{0}",0' -f $exe
    $name = 'RChat (Scoop)'
    $values = @(
        @($class, '', 'RChat settings export'),
        @($class, 'URL Protocol', ''),
        @("$class\DefaultIcon", '', $icon),
        @("$class\shell\open\command", '', $open),
        @($cap, 'ApplicationName', $name),
        @($cap, 'ApplicationDescription', 'Chat, make calls and share files'),
        @($cap, 'ApplicationIcon', $icon),
        @("$cap\FileAssociations", '.rchat', 'RChat.Scoop'),
        @("$cap\URLAssociations", 'rchat', 'RChat.Scoop'),
        @('Software\Classes\.rchat\OpenWithProgids', 'RChat.Scoop', ''),
        @('Software\RegisteredApplications', $name, $cap)
    )
    # If the command or any of the registered values was customized, keep the whole set.
    foreach ($entry in $values) {
        $path, $key, $expected = $entry
        $existing = $user.OpenSubKey($path)
        if ($null -eq $existing) { continue }
        try {
            $value = $existing.GetValue($key, $null, 'DoNotExpandEnvironmentNames')
            if ($null -ne $value -and ($value -isnot [string] -or $value -cne $expected)) { return }
        } finally {
            $existing.Dispose()
        }
    }
    if ($Remove) {
        $owner = $user.OpenSubKey("$class\shell\open\command")
        if ($null -eq $owner) { return }
        try {
            if ($owner.GetValue('') -cne $open) { return }
        } finally {
            $owner.Dispose()
        }
        [array]::Reverse($values)
    }
    foreach ($entry in $values) {
        $path, $key, $expected = $entry
        $node = if ($Remove) { $user.OpenSubKey($path, $true) } else { $user.CreateSubKey($path) }
        if ($null -eq $node) { continue }
        try {
            if ($Remove) {
                if ($node.GetValue($key) -ceq $expected) { $node.DeleteValue($key, $false) }
            } elseif ($null -eq $node.GetValue($key)) {
                $node.SetValue($key, $expected, 'String')
            }
        } finally {
            $node.Dispose()
        }
    }
    if (-not $Remove) { return }
    foreach ($path in @(
        "$class\shell\open\command", "$class\shell\open", "$class\shell", "$class\DefaultIcon",
        $class, "$cap\URLAssociations", "$cap\FileAssociations", $cap, 'Software\RChat\Scoop'
    )) {
        $node = $user.OpenSubKey($path)
        if ($null -eq $node) { continue }
        $empty = $node.SubKeyCount -eq 0 -and $node.ValueCount -eq 0
        $node.Dispose()
        if ($empty) { $user.DeleteSubKey($path, $false) }
    }
    if ($cmd -eq 'uninstall') {
        $run = $user.OpenSubKey('Software\Microsoft\Windows\CurrentVersion\Run', $true)
        if ($null -ne $run) {
            try {
                if ($run.GetValue('RChat') -ceq ('"{0}" --autostart' -f $exe)) {
                    $run.DeleteValue('RChat', $false)
                }
            } finally {
                $run.Dispose()
            }
        }
    }
} -Remove {{REMOVE}}
