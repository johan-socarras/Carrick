# Carrick's rules in Windows Firewall, run by the installer and the uninstaller.
#
# Without a rule that lets Carrick take connections in, Windows asks the first
# time it runs. If that question is turned down (Cancel, or no administrator
# rights), or answered for one kind of network only, Windows writes a rule that
# blocks Carrick, and copies between two computers on the same network go
# through the relay, slowly. So the installer, once and with the person's
# consent, takes away the rules that block Carrick's own programs and lets them
# take UDP in (what Carrick's direct connections use) on any kind of network.
# Carrick only talks to whoever has the code, so this lets no one else in.
#
# Whoever would rather not take connections in on networks marked as public
# turns that off under Settings, Network, which runs this too. The rules
# themselves are where that choice is kept, so an update, which runs Allow
# again, leaves it as it was.
#
#   powershell -File firewall.ps1 -Action <Check|Allow|Has|Remove|Public|Open|Restrict> -Dir <install folder>
#
# Check     exit 0 if Carrick's rules are there and nothing blocks it where
#           they let it in, 1 if not. Needs no administrator rights.
# Allow     takes away the rules that block carrick-gui.exe and carrick.exe in
#           -Dir, and adds Carrick's own: for any network, or without the
#           public ones if they were off. Needs administrator rights.
# Has       exit 0 if Carrick's own rules for -Dir are there, 1 if not.
# Remove    takes away Carrick's own rules for -Dir. Needs administrator rights.
# Public    exit 0 if any rule lets Carrick take connections in on public
#           networks, 1 if none does. Needs no administrator rights.
# Open      as Allow, for any network, whatever was chosen before.
# Restrict  as Allow, for domain and private networks only; the rules that
#           Windows wrote to allow Carrick stop covering public networks too.
#           Open and Restrict need administrator rights.
#
# Only rules for the two programs in -Dir are touched; but for Restrict, rules
# that Windows wrote to allow them are left alone. Runs on Windows PowerShell 5.1.
param(
    [Parameter(Mandatory)][ValidateSet('Check', 'Allow', 'Has', 'Remove', 'Public', 'Open', 'Restrict')][string]$Action,
    [Parameter(Mandatory)][string]$Dir
)
$ErrorActionPreference = 'Stop'
$group = 'Carrick'
$programs = 'carrick-gui.exe', 'carrick.exe' | ForEach-Object { [IO.Path]::GetFullPath((Join-Path $Dir $_)) }

# Rules keep the path as written, sometimes with %variables% and in any case.
function Test-Ours([string]$program) {
    if (-not $program) { return $false }
    $full = [Environment]::ExpandEnvironmentVariables($program)
    foreach ($p in $programs) { if ($full -ieq $p) { return $true } }
    $false
}

# Every rule for one of the two programs, with the program it is for. One
# query for the filters and one for their rules: a computer can have hundreds.
function Get-Rules {
    $for = @{}
    foreach ($filter in Get-NetFirewallApplicationFilter) {
        if (Test-Ours $filter.Program) { $for[$filter.InstanceID] = [Environment]::ExpandEnvironmentVariables($filter.Program) }
    }
    if ($for.Count -eq 0) { return }
    foreach ($rule in Get-NetFirewallRule -Name ([string[]]$for.Keys) -ErrorAction SilentlyContinue) {
        $rule | Add-Member -NotePropertyName CarrickProgram -NotePropertyValue $for[$rule.Name] -PassThru
    }
}

# The kinds of network a rule is for: domain 1, private 2, public 4; 0 is any.
$public = 4
function Get-Kinds($rule) { $kinds = [int]$rule.Profile; if ($kinds -eq 0) { 7 } else { $kinds -band 7 } }

# The rules that let Carrick take connections in on public networks.
function Get-Public { @(Get-Rules | Where-Object { "$($_.Enabled)" -eq 'True' -and "$($_.Direction)" -eq 'Inbound' -and "$($_.Action)" -eq 'Allow' -and ((Get-Kinds $_) -band $public) }) }

function Get-Own { @(Get-Rules | Where-Object { $_.Group -eq $group -and "$($_.Enabled)" -eq 'True' -and "$($_.Direction)" -eq 'Inbound' -and "$($_.Action)" -eq 'Allow' }) }

function Test-Ready {
    $rules = @(Get-Rules)
    $own = $rules | Where-Object { $_.Group -eq $group -and "$($_.Enabled)" -eq 'True' -and "$($_.Direction)" -eq 'Inbound' -and "$($_.Action)" -eq 'Allow' }
    # With public networks off, a rule that blocks only there is no hindrance.
    $kinds = 0
    foreach ($rule in $own) { $kinds = $kinds -bor (Get-Kinds $rule) }
    $blocking = $rules | Where-Object { "$($_.Enabled)" -eq 'True' -and "$($_.Action)" -eq 'Block' -and ((Get-Kinds $_) -band $kinds) }
    foreach ($p in $programs) {
        if (-not ($own | Where-Object { $_.CarrickProgram -ieq $p })) { return $false }
    }
    @($blocking).Count -eq 0
}

# Puts Carrick's own rules in place of any before, for any network or only for
# domain and private ones, and takes away those that block it there.
function Set-Own([bool]$everywhere) {
    $kinds = if ($everywhere) { 7 } else { 3 }
    # The computer's own rules only: rules from group policy are not seen
    # here, and an administrator's policy is theirs to change.
    Get-Rules | Where-Object { "$($_.Action)" -eq 'Block' -and ((Get-Kinds $_) -band $kinds) } | Remove-NetFirewallRule
    Get-Rules | Where-Object { $_.Group -eq $group } | Remove-NetFirewallRule
    foreach ($p in $programs) {
        $name = Split-Path -Leaf $p
        New-NetFirewallRule -DisplayName "Carrick ($name)" -Group $group -Description 'Lets Carrick take direct connections from the computer it copies with, so copies do not go through the relay. Added by the Carrick installer; taken away when Carrick is uninstalled.' `
            -Direction Inbound -Action Allow -Protocol UDP -Program $p -Profile $(if ($everywhere) { 'Any' } else { 'Domain', 'Private' }) | Out-Null
    }
}

switch ($Action) {
    'Check' { if (Test-Ready) { exit 0 } else { exit 1 } }
    'Has' { if ((Get-Own).Count -gt 0) { exit 0 } else { exit 1 } }
    'Allow' {
        # Turned off for public networks before: it stays off.
        $own = Get-Own
        $off = $own.Count -gt 0 -and @($own | Where-Object { (Get-Kinds $_) -band $public }).Count -eq 0
        Set-Own (-not $off)
        if (Test-Ready) { exit 0 } else { exit 1 }
    }
    'Public' { if ((Get-Public).Count -gt 0) { exit 0 } else { exit 1 } }
    'Open' {
        Set-Own $true
        if (Test-Ready) { exit 0 } else { exit 1 }
    }
    'Restrict' {
        Set-Own $false
        # What Windows wrote when its own question was accepted.
        foreach ($rule in Get-Public) {
            switch ((Get-Kinds $rule) -band 3) {
                0 { $rule | Remove-NetFirewallRule }
                1 { $rule | Set-NetFirewallRule -Profile Domain }
                2 { $rule | Set-NetFirewallRule -Profile Private }
                3 { $rule | Set-NetFirewallRule -Profile Domain, Private }
            }
        }
        if ((Get-Public).Count -eq 0) { exit 0 } else { exit 1 }
    }
    'Remove' {
        Get-Rules | Where-Object { $_.Group -eq $group } | Remove-NetFirewallRule
        exit 0
    }
}
