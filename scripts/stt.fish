function stt --description 'Nano 받아쓰기 시작 및 입력 후 검토'
    set -l root "$HOME/dev/playground/stt"
    if set -q STT_ROOT
        set root "$STT_ROOT"
    end
    set -l bus --user call dev.stt.Dictation /Voice dev.stt.Dictation
    set -l action toggle
    if test (count $argv) -gt 0
        set action $argv[1]
    end
    if test (count $argv) -gt 1
        echo 'stt help 로 사용법을 확인하세요.' >&2
        return 2
    end
    switch "$action"
        case toggle
            if command busctl $bus Toggle 2>/dev/null
                return 0
            end
            command setsid -f "$root/scripts/toggle-voice" </dev/null
        case tray
            if command busctl $bus State >/dev/null 2>&1
                return 0
            end
            command setsid -f "$root/scripts/toggle-voice" --tray </dev/null
        case cancel stop
            command busctl $bus Stop
        case status
            set -l state (command busctl --json=short $bus State 2>/dev/null)
            if test -n "$state"
                echo "$state" | /usr/bin/python -c 'import json,sys; print(json.load(sys.stdin)["data"][0])'
            else
                echo 'stt 실행 안 됨'
            end
        case help -h --help
            echo 'stt          녹음 시작 / 입력 후 검토'
            echo 'stt tray     마이크를 끈 채 트레이 실행'
            echo 'stt status   현재 상태'
            echo 'stt cancel   녹음 또는 검토 취소 (입력한 내용은 유지)'
        case '*'
            echo 'stt help 로 사용법을 확인하세요.' >&2
            return 2
    end
end
