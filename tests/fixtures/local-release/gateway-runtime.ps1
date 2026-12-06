$script:fixtureRoot = Split-Path -Parent $PSScriptRoot
$script:live = Join-Path $fixtureRoot 'fixture/live.json'

function Get-GatewayRoot { $fixtureRoot }
function Enable-GatewayDesiredState { }
function Get-GatewayProxyEnvironment { }
function Get-GatewayBootIdentity { 'fixture-boot' }
function Read-GatewayDesiredState {
    param($Key)
    $state = Read-FixtureLive
    if ($Key -eq 'chat2api') { [pscustomobject]@{ state = $state.intent; boot_id = $state.intent_boot } }
}
function Get-GatewayServiceDescriptors { @{ chat2api = @{ StartPath = 'gateway' }; usage = @{ StartPath = 'console' } } }
function Get-GatewayWorkerPortFilePath { param($Descriptor) Join-Path $fixtureRoot 'fixture/worker.port' }
function Get-GatewayStopIdentities { param($Descriptor) }

function Resolve-GatewayStartPath {
    param($Key)
    $name = if ($Key -eq 'chat2api') { 'um-gateway' } else { 'um-console' }
    Join-Path $fixtureRoot "data/runtime/bin/$name-candidate.exe"
}

function Read-FixtureLive { Get-Content -LiteralPath $live -Raw | ConvertFrom-Json -AsHashtable }
function Set-FixtureLive {
    param($State)
    $State | ConvertTo-Json | Set-Content -LiteralPath $live
}

function Get-GatewayServiceInspection {
    param($Key)
    $live = Read-FixtureLive
    $state = if ($Key -eq 'chat2api' -and [bool]$live.chat2api -ne [bool]$live.worker) { 'Degraded' }
        elseif ($live[$Key]) { 'Running' }
        else { 'Stopped' }
    @{ State = $state }
}

function Start-GatewayService {
    param($Key)
    $state = Read-FixtureLive
    if ($Key -eq 'chat2api') {
        $state.intent = 'running'
        $state.intent_boot = Get-GatewayBootIdentity
        $state.watch_armed = $true
        Set-FixtureLive $state
    }
    if ($state[$Key]) { return @{ Status = 'AlreadyRunning' } }
    $path = Resolve-GatewayStartPath $Key
    if ($Key -eq 'usage' -and $state.fail_console_start -and (Get-Content -LiteralPath $path -Raw) -eq 'console-candidate') {
        return @{ Status = 'Failed' }
    }
    $state.sequence++
    $state[$Key] = $state.sequence
    if ($Key -eq 'chat2api' -and -not $state.worker) { $state.worker = 2 * $state.chat2api }
    Set-FixtureLive $state
    if ($Key -eq 'chat2api') { @('18000', $state.worker) | Set-Content (Get-GatewayWorkerPortFilePath @{}) }
    @{ Status = 'Started' }
}

function Stop-GatewayService {
    param($Key, [switch]$KeepDesiredState)
    $state = Read-FixtureLive
    if ($Key -eq 'chat2api' -and -not $KeepDesiredState) {
        $state.intent = 'stopped'
        $state.intent_boot = Get-GatewayBootIdentity
        $state.watch_armed = $false
    }
    $state[$Key] = 0
    if ($Key -eq 'chat2api') {
        if ($state.partial_gateway_stop) {
            Set-FixtureLive $state
            return @{ Status = 'StopRefused' }
        }
        $state.worker = 0
    }
    Set-FixtureLive $state
    @{ Status = 'Stopped' }
}

function Get-NetTCPConnection {
    [CmdletBinding()]
    param($State, $LocalAddress, $LocalPort)
    if ($State -ne 'Listen' -or $LocalAddress -ne '127.0.0.1') { throw 'Invalid listener lookup' }
    $running = Read-FixtureLive
    $owner = switch ($LocalPort) {
        8000 { $running.chat2api }
        18000 { $running.worker }
        8001 { $running.usage }
        default { throw 'Unexpected port' }
    }
    if ($owner) { @{ OwningProcess = $owner } }
}

function Get-Process {
    [CmdletBinding()]
    param($Id, $Name)
    if ($Name) { return }
    if ($Id -eq $PID) { return Microsoft.PowerShell.Management\Get-Process -Id $Id }
    $state = Read-FixtureLive
    $key = if ($Id -eq $state.usage) { 'usage' } else { 'chat2api' }
    @{ Id = $Id; Path = Resolve-GatewayStartPath $key; StartTime = [DateTime]::Now.AddMinutes(1) }
}

function Get-CimInstance {
    param($ClassName, $Filter)
    $processId = [int]($Filter -replace 'ProcessId=', '')
    $state = Read-FixtureLive
    $mode = if ($processId -eq $state.usage) { 'production' }
        elseif ($processId -eq $state.chat2api) { 'ingress' } else { 'worker' }
    @{ CommandLine = "fake.exe --mode $mode" }
}

function Invoke-WebRequest {
    [CmdletBinding()]
    param([uri]$Uri, $Method, $Headers, $ContentType, $Body, $TimeoutSec, $MaximumRedirection, [switch]$UseBasicParsing)
    if ($Uri.Host -ne '127.0.0.1') { throw 'Non-loopback request' }
    $state = Read-FixtureLive
    $status = 200
    $mime = 'application/json'
    $content = switch ("$($Uri.Port)$($Uri.AbsolutePath)") {
        '8000/health' { '{}' }
        '8000/ready' { '{"status":"ready"}' }
        '8000/v1/chat/completions' {
            if ($Method -ne 'Post' -or -not (ConvertFrom-Json $Body).stream) { throw 'Expected a streamed model request' }
            if ($state.chat_http_error_body) {
                $status = 502
                $state.chat_http_error_body
                break
            }
            if ($state.upstream_outage) {
                $status = 503
                '{"error":{"code":"upstream_unavailable","upstream_status":503}}'
                break
            }
            if ($state.auth_required) {
                $status = 503
                '{"error":{"code":"reauthentication_required","detail":"no_local_credential"}}'
                break
            }
            $mime = 'text/event-stream; charset=utf-8'
            $chunk = "data: {`"choices`":[{`"index`":0,`"delta`":{`"content`":`"OK`"},`"finish_reason`":null}]} `n`n"
            if ($state.stream_error_message) {
                $errorEvent = @{ error = @{ type = 'upstream_error'; code = 'upstream_stream_error'; detail = @{
                    reason = 'upstream_stream_error'; upstream_message = $state.stream_error_message
                } } } | ConvertTo-Json -Depth 4 -Compress
                $chunk + "data: $errorEvent`n`n"
            } elseif ($state.incomplete_stream) { $chunk }
            else { $chunk + "data: {`"choices`":[{`"index`":0,`"delta`":{},`"finish_reason`":`"stop`"}]}`n`ndata: [DONE]`n`n" }
        }
        '8001/health' { '{}' }
        '8001/gw/usagesrv/api/console/um/upstream-faults' { '{"status":"ok","history":[]}' }
        default {
            if ($Uri.Port -ne 8001 -or -not $state.usage) { throw 'Unexpected route' }
            $relative = if ($Uri.AbsolutePath -eq '/') { 'index.html' } else { $Uri.AbsolutePath.TrimStart('/') }
            $file = Join-Path $fixtureRoot "web/dist/$relative"
            $content = [IO.File]::ReadAllText($file)
            if ($state.fail_console_page -and $Uri.AbsolutePath -ne '/' -and $content -eq 'web-candidate') {
                'stale candidate response'
            } else { $content }
        }
    }
    if ($status -ne 200) {
        $response = [Net.Http.HttpResponseMessage]::new($status)
        $errorRecord = [Management.Automation.ErrorRecord]::new(
            [Microsoft.PowerShell.Commands.HttpResponseException]::new('fixture HTTP error', $response),
            'WebCmdletWebResponseException', [Management.Automation.ErrorCategory]::InvalidOperation, $Uri)
        $errorRecord.ErrorDetails = [Management.Automation.ErrorDetails]::new($content)
        $PSCmdlet.ThrowTerminatingError($errorRecord)
    }
    @{
        StatusCode = $status; Headers = @{ 'Content-Type' = $mime; 'X-Request-Id' = 'fixture-request-id' }; Content = $content
        RawContentStream = [IO.MemoryStream]::new([Text.Encoding]::UTF8.GetBytes($content))
    }
}
