#Requires -Version 7.0
[CmdletBinding()]
param(
    [string] $AppPath,
    [ValidateSet('All', 'Msix', 'Portable')]
    [string] $Target = 'All',
    [ValidatePattern('^\d{1,5}\.\d{1,5}\.\d{1,5}\.\d{1,5}$')]
    [string] $Version = '1.3.8.0',
    [string] $PackageName = 'FlashNote.Editor',
    [string] $DisplayName = '闪记 FlashNote',
    [string] $Publisher = 'CN=FlashNote',
    [string] $PublisherDisplayName = 'FlashNote',
    [ValidatePattern('^[a-fA-F0-9]{40}$')]
    [string] $SigningThumbprint,
    [string] $SigningPfxPath,
    [string] $SigningPfxPassword,
    [switch] $SelfSignTest,
    [string] $TimestampServer = 'http://timestamp.digicert.com',
    [string] $VCRuntimePath,
    [switch] $ValidateOnly
)

$ErrorActionPreference = 'Stop'
$signingModes = @($SigningThumbprint, $SigningPfxPath, $(if ($SelfSignTest) { 'SelfSignTest' } else { '' })) |
    Where-Object { -not [string]::IsNullOrEmpty($_) }
if ($signingModes.Count -gt 1) {
    throw 'Specify at most one of -SigningThumbprint, -SigningPfxPath, or -SelfSignTest.'
}
if ($SigningPfxPassword -and -not $SigningPfxPath) {
    throw '-SigningPfxPassword requires -SigningPfxPath.'
}

$buildMsix = $Target -in @('All', 'Msix')
$buildPortable = $Target -in @('All', 'Portable')

$repo = Split-Path -Parent $PSScriptRoot
$crate = Join-Path $repo 'crates\flash-windows'
$cargoManifest = Join-Path $crate 'Cargo.toml'
$dest = Join-Path $PSScriptRoot 'dist'
$null = New-Item -ItemType Directory -Path $dest -Force
$work = Join-Path $dest ('build-' + [guid]::NewGuid().ToString('N'))

$sdk = $null
$makeAppx = $null
$makePri = $null
$signTool = $null
if ($buildMsix -or $SigningThumbprint -or $SigningPfxPath -or $SelfSignTest) {
    $sdk = Get-ChildItem -Path "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makeappx.exe" -ErrorAction SilentlyContinue |
        Sort-Object { [Version]$_.Directory.Parent.Name } -Descending |
        Select-Object -First 1 -ExpandProperty DirectoryName
    if (-not $sdk) { throw 'Windows SDK with MakeAppx, MakePri and SignTool is required.' }
    $makeAppx = Join-Path $sdk 'makeappx.exe'
    $signTool = Join-Path $sdk 'signtool.exe'
    $makePri = Join-Path $sdk 'makepri.exe'
    if (-not (Test-Path -LiteralPath $makePri -PathType Leaf)) {
        $makePri = Get-ChildItem -Path "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makepri.exe" -ErrorAction SilentlyContinue |
            Sort-Object { [Version]$_.Directory.Parent.Name } -Descending |
            Select-Object -First 1 -ExpandProperty FullName
    }
    if ($buildMsix -and (-not $makePri -or -not (Test-Path -LiteralPath $makePri -PathType Leaf))) {
        throw 'Windows SDK MakePri (makepri.exe) is required.'
    }
}

# Bundle an app-local, Microsoft-signed x64 VCRUNTIME140.dll in both MSIX and Portable outputs.
if (-not $VCRuntimePath) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (Test-Path -LiteralPath $vswhere -PathType Leaf) {
        $paths = & $vswhere -products '*' -utf8 -find 'VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT\vcruntime140.dll'
        if ($LASTEXITCODE -ne 0) { throw 'Could not query Visual Studio redistributable files.' }
        $VCRuntimePath = $paths | Where-Object { $_ } | ForEach-Object { Get-Item -LiteralPath $_ } |
            Sort-Object { $_.VersionInfo.FileVersionRaw } -Descending |
            Select-Object -First 1 -ExpandProperty FullName
    }
}
if (-not $VCRuntimePath) {
    throw 'Install the Visual Studio x64 C++ redistributable files or supply -VCRuntimePath.'
}

function Assert-FlashX64([string] $File) {
    $reader = [System.Reflection.PortableExecutable.PEReader]::new([IO.File]::OpenRead($File))
    try {
        if ($reader.PEHeaders.CoffHeader.Machine -ne 'Amd64') {
            throw "Expected an x64 binary: $File"
        }
    } finally { $reader.Dispose() }
}

function Invoke-CheckedTool([string] $Exe, [string[]] $Arguments) {
    & $Exe @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Exe failed with exit code $LASTEXITCODE" }
}

function Set-FlashSignature([string] $File) {
    if (-not $SigningThumbprint) { return }
    Invoke-CheckedTool $signTool @('sign', '/fd', 'SHA256', '/sha1', $SigningThumbprint, '/tr', $TimestampServer, '/td', 'SHA256', $File)
    Invoke-CheckedTool $signTool @('verify', '/pa', $File)
}

function Invoke-SelfSignedMsixSignature(
    [string] $File,
    [string[]] $CertArgs,
    [string] $ExpectedThumbprint,
    [bool] $AllowNoTimestampFallback = $false
) {
    $tsaList = @()
    if ($TimestampServer) { $tsaList += $TimestampServer }
    if ($tsaList -notcontains 'http://timestamp.sectigo.com') {
        $tsaList += 'http://timestamp.sectigo.com'
    }

    $signed = $false
    $timestamped = $false
    foreach ($tsa in $tsaList) {
        $signArgs = @('sign', '/fd', 'SHA256') + $CertArgs + @('/tr', $tsa, '/td', 'SHA256', $File)
        & $signTool @signArgs
        if ($LASTEXITCODE -eq 0) {
            $signed = $true
            $timestamped = $true
            Write-Host "Self-signed MSIX timestamped via $tsa."
            break
        }
        Write-Warning "Timestamping via $tsa failed (exit code $LASTEXITCODE)."
    }

    if (-not $signed) {
        if ($AllowNoTimestampFallback -or -not $TimestampServer) {
            Write-Warning 'Signing self-signed MSIX without an RFC 3161 timestamp.'
            $signArgs = @('sign', '/fd', 'SHA256') + $CertArgs + @($File)
            Invoke-CheckedTool $signTool $signArgs
            $signed = $true
        } else {
            throw "Failed to timestamp self-signed MSIX with any configured TSA: $($tsaList -join ', ')"
        }
    }

    $sig = Get-AuthenticodeSignature -LiteralPath $File
    if (-not $sig.SignerCertificate -or $sig.SignerCertificate.Thumbprint -ne $ExpectedThumbprint) {
        $actual = if ($sig.SignerCertificate) { $sig.SignerCertificate.Thumbprint } else { '<none>' }
        throw "Signed MSIX certificate thumbprint mismatch. Expected $ExpectedThumbprint, got $actual."
    }
    $tsInfo = if ($sig.TimeStamperCertificate) { "timestamp=$($sig.TimeStamperCertificate.Subject)" } elseif ($timestamped) { 'timestamp=applied' } else { 'timestamp=none' }
    Write-Host "Verified MSIX self-signature (thumbprint=$ExpectedThumbprint, $tsInfo)."
}

function Copy-ReleaseDocs([string] $StageDir) {
    $entries = @()
    $readme = Join-Path $repo 'README.md'
    if (Test-Path -LiteralPath $readme -PathType Leaf) {
        $entries += Get-Item -LiteralPath $readme
    } else {
        Write-Warning 'README.md is absent. Only available guides will be bundled.'
    }
    $guides = Join-Path $repo 'docs'
    if (Test-Path -LiteralPath $guides -PathType Container) {
        $entries += Get-ChildItem -LiteralPath $guides -Recurse -File |
            Where-Object { $_.Extension -in '.md', '.txt', '.png', '.jpg', '.jpeg', '.webp', '.gif' } |
            Sort-Object FullName
    }
    $documents = @()
    foreach ($item in $entries) {
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { continue }
        $rel = [IO.Path]::GetRelativePath($repo, $item.FullName)
        $targetPath = Join-Path $StageDir $rel
        $null = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($targetPath))
        if ($item.Extension -eq '.md') {
            $text = [IO.File]::ReadAllText($item.FullName) -replace '\[([^\]\r\n]+)\]\(\.\./((?:src|crates|tools|packaging)/[^)]+)\)', '$1 (`$2`)'
            [IO.File]::WriteAllText($targetPath, $text)
        } else {
            Copy-Item -LiteralPath $item.FullName -Destination $targetPath
        }
        $documents += $rel
    }
    return $documents
}

$pfxCert = $null
$pfxFullPath = $null
if ($SigningThumbprint) {
    $cert = Get-Item -LiteralPath "Cert:\CurrentUser\My\$SigningThumbprint" -ErrorAction Stop
    if (-not $cert.HasPrivateKey) { throw 'Code signing key missing.' }
    $Publisher = $cert.Subject
} elseif ($SigningPfxPath) {
    $pfxFullPath = (Resolve-Path -LiteralPath $SigningPfxPath).ProviderPath
    $pfxCert = [System.Security.Cryptography.X509Certificates.X509Certificate2]::new(
        $pfxFullPath,
        $SigningPfxPassword,
        [System.Security.Cryptography.X509Certificates.X509KeyStorageFlags]::DefaultKeySet
    )
    if (-not $pfxCert.HasPrivateKey) {
        $pfxCert.Dispose()
        throw 'PFX signing certificate does not contain a private key.'
    }
    if ($PSBoundParameters.ContainsKey('Publisher')) {
        if ($pfxCert.Subject -ne $Publisher) {
            $subj = $pfxCert.Subject
            $pfxCert.Dispose()
            throw "PFX subject ($subj) does not match -Publisher ($Publisher)."
        }
    } else {
        $Publisher = $pfxCert.Subject
    }
}

if (-not $AppPath) {
    $AppPath = Join-Path $repo 'target\release\FlashNote.exe'
    Invoke-CheckedTool 'cargo.exe' @('build', '--locked', '--manifest-path', (Join-Path $repo 'Cargo.toml'), '--release', '--bin', 'FlashNote')
}
$AppPath = (Resolve-Path -LiteralPath $AppPath).ProviderPath
if ((Split-Path -Leaf $AppPath) -ne 'FlashNote.exe') { throw 'Expected FlashNote.exe' }
Assert-FlashX64 $AppPath

$storeAssetsDir = Join-Path $PSScriptRoot 'store-assets'
if ($buildMsix -and (-not (Test-Path -LiteralPath (Join-Path $storeAssetsDir 'File-code.png') -PathType Leaf) -or
    -not (Test-Path -LiteralPath (Join-Path $storeAssetsDir 'StoreLogo.scale-100.png') -PathType Leaf))) {
    Write-Host 'Generating Microsoft Store visual assets via Draw-Icon.ps1...'
    Invoke-CheckedTool 'pwsh.exe' @('-NoLogo', '-NoProfile', '-File', (Join-Path $PSScriptRoot 'Draw-Icon.ps1'))
}

$shellDll = $null
if ($buildMsix) {
    Invoke-CheckedTool 'cargo.exe' @('build', '--locked', '--manifest-path', $cargoManifest, '--package', 'flash-shell', '--release', '-j', '2', '--target-dir', (Join-Path $crate 'target'))
    $shellDll = Join-Path $crate 'target\release\flash_shell.dll'
    Assert-FlashX64 $shellDll
}

$null = New-Item -ItemType Directory -Path $work -Force

try {
    # Validate VCRUNTIME140.dll once.
    $runtimeStage = Join-Path $work 'VCRUNTIME140.dll'
    Copy-Item -LiteralPath $VCRuntimePath -Destination $runtimeStage
    Assert-FlashX64 $runtimeStage
    $signature = Get-AuthenticodeSignature -LiteralPath $runtimeStage
    $info = [Diagnostics.FileVersionInfo]::GetVersionInfo($runtimeStage)
    if ($signature.Status -ne 'Valid' -or
        $signature.SignerCertificate.Subject -notmatch '(^|, )O=Microsoft Corporation(,|$)' -or
        $info.OriginalFilename -ne 'vcruntime140.dll' -or
        $info.FileMajorPart -ne 14) {
        throw 'Expected a Microsoft-signed release copy of VCRUNTIME140.dll.'
    }
    Write-Host "Bundling Microsoft VCRUNTIME140.dll x64 $($info.FileVersion)."

    $noticesText = @(foreach ($notice in 'latex-rust-MIT.txt', 'mermaid-rs-MIT.txt', 'STIX-OFL.txt') {
        "---- $notice ----"
        Get-Content -LiteralPath (Join-Path $repo "assets\markdown\$notice") -Encoding utf8 -Raw
    }) -join [Environment]::NewLine
    $noticesStage = Join-Path $work 'Markdown-Notices.txt'
    $noticesText | Set-Content -LiteralPath $noticesStage -Encoding utf8

    $appStage = Join-Path $work 'FlashNote.exe'
    Copy-Item -LiteralPath $AppPath -Destination $appStage
    Set-FlashSignature $appStage

    $base = "FlashNote-$Version-x64"
    $artifacts = @()
    $cerExport = $null

    if ($buildMsix) {
        $msixStage = Join-Path $work 'msix'
        $assetsOut = Join-Path $msixStage 'Assets'
        $null = New-Item -ItemType Directory -Path $msixStage, $assetsOut -Force

        Copy-Item -LiteralPath $appStage -Destination (Join-Path $msixStage 'FlashNote.exe')
        $shellStage = Join-Path $msixStage 'flash_shell.dll'
        Copy-Item -LiteralPath $shellDll -Destination $shellStage
        Set-FlashSignature $shellStage
        Copy-Item -LiteralPath $runtimeStage -Destination (Join-Path $msixStage 'VCRUNTIME140.dll')
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'Windows.txt') -Destination (Join-Path $msixStage 'Windows.txt')
        Copy-Item -LiteralPath $noticesStage -Destination (Join-Path $msixStage 'Markdown-Notices.txt')
        $null = Copy-ReleaseDocs $msixStage

        Get-ChildItem -LiteralPath $storeAssetsDir -File -Filter '*.png' |
            ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $assetsOut $_.Name) }

        $template = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'Store.appxmanifest') -Raw -Encoding utf8
        $esc = { param([string]$s) [System.Security.SecurityElement]::Escape($s) }
        $manifest = $template.
            Replace('@PACKAGE_NAME@', (& $esc $PackageName)).
            Replace('@DISPLAY_NAME@', (& $esc $DisplayName)).
            Replace('@PUBLISHER@', (& $esc $Publisher)).
            Replace('@PUBLISHER_DISPLAY_NAME@', (& $esc $PublisherDisplayName)).
            Replace('@VERSION@', $Version)
        [IO.File]::WriteAllText((Join-Path $msixStage 'AppxManifest.xml'), $manifest, [Text.UTF8Encoding]::new($false))

        $priConfig = Join-Path $work 'priconfig.xml'
        $priOut = Join-Path $msixStage 'resources.pri'
        Invoke-CheckedTool $makePri @('createconfig', '/cf', $priConfig, '/dq', 'zh-CN', '/o')
        Invoke-CheckedTool $makePri @('new', '/pr', $msixStage, '/cf', $priConfig, '/in', $PackageName, '/of', $priOut, '/o')
        $strayPri = Join-Path $msixStage 'priconfig.xml'
        if (Test-Path -LiteralPath $strayPri -PathType Leaf) {
            Remove-Item -LiteralPath $strayPri -Force
        }

        $msixWork = Join-Path $work "$base.msix"
        Invoke-CheckedTool $makeAppx @('pack', '/o', '/d', $msixStage, '/p', $msixWork)

        if ($SigningThumbprint) {
            Set-FlashSignature $msixWork
        } elseif ($SigningPfxPath) {
            $certArgs = @('/f', $pfxFullPath)
            if ($SigningPfxPassword) {
                $certArgs += @('/p', $SigningPfxPassword)
            }
            Invoke-SelfSignedMsixSignature -File $msixWork -CertArgs $certArgs -ExpectedThumbprint $pfxCert.Thumbprint -AllowNoTimestampFallback $false
            $cerWork = Join-Path $work "$base.cer"
            [IO.File]::WriteAllBytes($cerWork, $pfxCert.Export([System.Security.Cryptography.X509Certificates.X509ContentType]::Cert))
            $cerExport = $cerWork
        } elseif ($SelfSignTest) {
            $friendly = "FlashNote Local Store Test ($Publisher)"
            $cert = Get-ChildItem -LiteralPath 'Cert:\CurrentUser\My' |
                Where-Object {
                    $_.Subject -eq $Publisher -and
                    $_.HasPrivateKey -and
                    $_.FriendlyName -eq $friendly -and
                    $_.NotAfter -gt (Get-Date).AddDays(7)
                } |
                Sort-Object NotAfter -Descending |
                Select-Object -First 1
            if (-not $cert) {
                $cert = New-SelfSignedCertificate `
                    -Type Custom `
                    -Subject $Publisher `
                    -KeyAlgorithm RSA `
                    -KeyLength 3072 `
                    -HashAlgorithm SHA256 `
                    -KeyUsage DigitalSignature `
                    -NotAfter (Get-Date).AddYears(10) `
                    -FriendlyName $friendly `
                    -CertStoreLocation 'Cert:\CurrentUser\My' `
                    -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}')
            }
            Invoke-SelfSignedMsixSignature -File $msixWork -CertArgs @('/sha1', $cert.Thumbprint) -ExpectedThumbprint $cert.Thumbprint -AllowNoTimestampFallback $true
            $cerWork = Join-Path $work "$base.cer"
            $null = Export-Certificate -Cert $cert -FilePath $cerWork -Force
            $cerExport = $cerWork
        }
        $artifacts += $msixWork
        Write-Host "Validated MSIX package layout for $PackageName ($Version)."
    }

    if ($buildPortable) {
        $portableStage = Join-Path $work 'portable'
        $null = New-Item -ItemType Directory -Path $portableStage -Force
        $portableFiles = @('FlashNote.exe', 'VCRUNTIME140.dll', 'Windows.txt', 'Markdown-Notices.txt')
        Copy-Item -LiteralPath $appStage -Destination (Join-Path $portableStage 'FlashNote.exe')
        Copy-Item -LiteralPath $runtimeStage -Destination (Join-Path $portableStage 'VCRUNTIME140.dll')
        Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'Windows.txt') -Destination (Join-Path $portableStage 'Windows.txt')
        Copy-Item -LiteralPath $noticesStage -Destination (Join-Path $portableStage 'Markdown-Notices.txt')
        $null = New-Item -ItemType File -Path (Join-Path $portableStage 'portable.flag')
        $documents = @(Copy-ReleaseDocs $portableStage)

        $zipWork = Join-Path $work "$base-portable.zip"
        [IO.Compression.ZipFile]::CreateFromDirectory($portableStage, $zipWork)
        $archive = [IO.Compression.ZipFile]::OpenRead($zipWork)
        try {
            foreach ($entry in ($portableFiles + 'portable.flag' + $documents)) {
                if (-not $archive.GetEntry($entry.Replace('\', '/'))) {
                    throw "Missing portable file: $entry"
                }
            }
        } finally { $archive.Dispose() }
        $artifacts += $zipWork
        Write-Host "Validated portable ZIP with $($documents.Count) documentation files."
    }

    foreach ($file in $artifacts) {
        if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
            throw "Missing artifact: $file"
        }
    }

    if (-not $ValidateOnly) {
        $copied = @()
        foreach ($file in $artifacts) {
            $outPath = Join-Path $dest (Split-Path -Leaf $file)
            Copy-Item -LiteralPath $file -Destination $outPath -Force
            $copied += $outPath
        }
        $cerDest = $null
        if ($cerExport) {
            $cerDest = Join-Path $dest (Split-Path -Leaf $cerExport)
            Copy-Item -LiteralPath $cerExport -Destination $cerDest -Force
            $copied += $cerDest
        }
        $shaDest = Join-Path $dest "$base-SHA256.txt"
        ($copied | ForEach-Object {
            '{0}  {1}' -f (Get-FileHash -LiteralPath $_ -Algorithm SHA256).Hash, (Split-Path -Leaf $_)
        }) | Set-Content -LiteralPath $shaDest -Encoding ascii

        Write-Host "Output directory: $dest"
        foreach ($file in $copied) { Write-Host "  - $(Split-Path -Leaf $file)" }
        Write-Host "  - $(Split-Path -Leaf $shaDest)"

        if ($cerDest) {
            $msixDest = Join-Path $dest "$base.msix"
            Write-Host "Public cert: $cerDest"
            Write-Host ''
            Write-Host 'Local sideload install (run in an elevated PowerShell):'
            Write-Host "  Import-Certificate -FilePath `"$cerDest`" -CertStoreLocation Cert:\LocalMachine\TrustedPeople"
            Write-Host "  Add-AppxPackage -Path `"$msixDest`""
            Write-Host 'Local WACK check (Windows App Certification Kit):'
            Write-Host "  & `"${env:ProgramFiles(x86)}\Windows Kits\10\App Certification Kit\appcert.exe`" test -appxpackagepath `"$msixDest`" -reportoutputpath `"$(Join-Path $dest "$base-wack.xml")`""
        }
    }
} finally {
    if ($pfxCert) {
        $pfxCert.Dispose()
    }
    if (Test-Path -LiteralPath $work) {
        $full = [IO.Path]::GetFullPath($work)
        if (($full -eq (Resolve-Path -LiteralPath $work).ProviderPath) -and
            ((Split-Path -Parent $full) -eq [IO.Path]::GetFullPath($dest)) -and
            ((Split-Path -Leaf $full) -match '^build-[a-f0-9]{32}$')) {
            Remove-Item -LiteralPath $full -Recurse -Force
        }
    }
}
