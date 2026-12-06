# upcast

명령줄에서 내 YouTube 채널에 영상을 올리는 CLI입니다 (YouTube Data API v3, Rust).
파이썬 [`ytup`](../../youtube-uploader)을 옮긴 것으로, 명령·옵션·출력·종료 코드가 같습니다.

- Google OAuth 앱 이름: **Upcast** (GCP 프로젝트 `youtube-uploader-110151`)
- 홈페이지·개인정보처리방침·약관: <https://upcast.enviest.com> ([`upcast-site/`](../upcast-site/))

## 설치

```sh
cargo install --path .
```

## 설정 파일 (`~/.config/upcast`, 권한 700)

| 파일 | 내용 |
|---|---|
| `client.json` | Google Cloud 콘솔에서 내려받은 OAuth **데스크톱 앱** 클라이언트 |
| `tokens/<profile>.json` | 채널별 로그인 토큰 (600) |

`UPCAST_CONFIG_DIR`로 위치를 바꿀 수 있습니다. 토큰 파일은 google-auth(파이썬)와 같은 필드 이름을 써서 예전 `ytup` 토큰도 읽습니다.
다만 갱신할 때 `client_id`/`client_secret` 없이 다시 쓰므로, `ytup`과 같은 폴더를 함께 쓰지 말고 복사해서 쓰세요.

`upcast auth`는 기본 브라우저로 로그인 주소를 엽니다. `UPCAST_NO_BROWSER=1`이면 열지 않고 주소만 stderr에 찍으니, 원하는 브라우저에 붙여 넣으면 됩니다.

```sh
mkdir -p ~/.config/upcast && chmod 700 ~/.config/upcast
cp -R ~/.config/youtube-uploader/{client.json,tokens} ~/.config/upcast/
```

## 사용법

```sh
upcast auth   --profile minsim     # 처음 한 번. 브라우저에서 계정과 채널을 고른다
upcast whoami --profile minsim

upcast upload video.mp4 --profile minsim \
  --title "제목" --description-file desc.txt --tags "법안,국회" \
  --synthetic --category 25 --language ko \
  --thumbnail thumb.png \
  --privacy private --publish-at 2026-12-07T21:00:00+09:00 \
  --expect-channel UCONzsxB7MylnZLKuUb74c9g

upcast status VIDEO_ID --profile minsim
upcast set-privacy VIDEO_ID public --profile minsim
upcast comment VIDEO_ID "첫 댓글" --profile minsim
```

- 결과는 stdout에 JSON 한 개(`video_id`, `url`, `shorts_url`, `privacy` …), 진행 상황과 경고는 stderr.
- `--synthetic`: 「변경되거나 합성된 콘텐츠」 표시(`containsSyntheticMedia`). 실사형 AI 영상이면 꼭 붙입니다.
- `--publish-at`: 비공개로 올린 뒤 그 시각에 공개. `--privacy private`일 때만.
- `--comment`: 일부 공개·공개로 올릴 때만 답니다. YouTube가 비공개 영상엔 댓글을 받지 않아서, 비공개 업로드면 건너뛰고 공개 범위를 바꾼 뒤 `upcast comment`로 답니다.
- `--thumbnail`: 채널에 맞춤 썸네일 권한(채널 인증)이 있어야 합니다. 없으면 403이 나고 업로드 결과의 `thumbnail`에 오류가 남습니다.
- `--expect-channel`: 로그인 채널이 다르면 올리지 않고 종료 코드 5.
- `--dry-run`: 요청 본문만 출력.
- 썸네일은 처리가 끝나길 기다린 뒤(`--thumbnail-wait`, 기본 600초) 넣고, 실패해도 업로드 실패로 치지 않습니다.
- `ffprobe`가 있으면 가로 영상·3분 초과를 쇼츠 경고로 알려 줍니다.

## 종료 코드

| 코드 | 뜻 |
|---|---|
| 0 | 성공 |
| 2 | 입력 오류 |
| 3 | 다시 로그인 필요 (`upcast auth`) |
| 4 | API 오류 |
| 5 | 채널 불일치 |

## 구조

| 파일 | 역할 |
|---|---|
| `src/main.rs` | 명령줄 파싱(clap), 명령 실행, JSON 출력 |
| `src/body.rs` | 요청 본문·태그·예약 시각 검사 (순수 함수) |
| `src/oauth.rs` | 루프백 + PKCE 로그인, 토큰 저장·갱신 |
| `src/youtube.rs` | YouTube API 호출, 재개 가능한 업로드(8 MiB 단위, 5xx·네트워크 오류 재시도) |
| `src/config.rs` | 설정 폴더, `client.json`, 비공개 파일 쓰기 |
| `src/probe.rs` | ffprobe로 크기·길이 읽기 |

## OAuth 범위

`youtube.upload`(업로드·썸네일), `youtube.force-ssl`(채널 확인, 상태 조회, 공개 범위 변경, 댓글).
범위를 바꾸면 GCP 「데이터 액세스」와 [`upcast-site`](../upcast-site/)의 방침도 함께 고칩니다.

## 테스트

```sh
cargo test
cargo clippy --all-targets
```
