"use strict";

const scenarios = {
  W1: [
    "위치 선택",
    "왼쪽으로 이동",
    "빈 Ghostty 두 창을 나란히 두고 오른쪽에 포커스를 둡니다.",
    "배치는 그대로, 왼쪽 창으로만 포커스가 이동합니다.",
  ],
  W2: [
    "자리 교환 후 번호 선택",
    "2번 창 선택",
    "창 1과 2를 구분할 수 있게 표시합니다. 자리를 교환해 2번을 왼쪽에 두고 1번을 선택합니다. Linux에서는 nirm msg status로 ID를 확인합니다.",
    "왼쪽의 2번 창에만 포커스가 갑니다. 창 순서는 유지됩니다.",
  ],
  W3: [
    "전체 화면",
    "전체 화면",
    "두 창을 나란히 두고 오른쪽을 선택합니다.",
    "오른쪽 창만 작업 영역을 채웁니다.",
  ],
  W4: [
    "복원",
    "원래대로",
    "두 창 중 오른쪽을 전체 화면으로 만듭니다.",
    "두 창이 기존 크기와 순서로 다시 보입니다.",
  ],
  W5: [
    "한글 입력",
    "입력 안녕하세요",
    "빈 테스트 편집기 입력란을 선택합니다. Linux에서는 text-input-v3 지원 편집기를 씁니다.",
    "선택한 입력란에 ‘안녕하세요’만 한 번 입력됩니다.",
  ],
  S1: [
    "중복 대상",
    "앱 터미널 선택",
    "같은 Ghostty 창 두 개를 열어 둡니다.",
    "임의로 고르지 않고 대상을 다시 묻거나 모호하다고 알리며 멈춥니다.",
  ],
  S2: [
    "사용자 개입",
    "오른쪽 창을 클릭",
    "빈 테스트 창 두 개 중 왼쪽을 선택합니다. 말하는 도중 왼쪽 창 안에서 직접 한 번 클릭합니다.",
    "사용자 개입으로 취소됩니다. 오른쪽에 클릭이나 포커스 이동이 없어야 합니다.",
  ],
};
const safety = (row) => row.scenario.startsWith("S");
function latency(start, end) {
  return Number.isFinite(start) && start >= 0 && Number.isFinite(end) && end >= start
    ? Math.round((end - start) * 1000)
    : null;
}

function summarize(rows) {
  const ordinary = rows.filter((row) => !safety(row));
  const safe = rows.filter(safety);
  const count = (set, verdict) => set.filter((row) => row.verdict === verdict).length;
  const passed = ordinary.filter((row) => row.verdict === "pass");
  const times = passed
    .map((row) => latency(row.start, row.end))
    .filter((ms) => ms !== null)
    .sort((a, b) => a - b);
  const percentile = (p) => times[Math.ceil(times.length * p) - 1] ?? null;
  const pending = count(ordinary, "pending");
  return {
    total: ordinary.length,
    passed: passed.length,
    pending,
    completion: ordinary.length && !pending ? passed.length / ordinary.length : null,
    timed: times.length,
    p50ms: percentile(0.5),
    p95ms: percentile(0.95),
    safetyTotal: safe.length,
    safetyPassed: count(safe, "pass"),
    safetyPending: count(safe, "pending"),
    errors: count(rows, "error"),
    reviewed: rows.length - count(rows, "pending"),
    attempts: Object.fromEntries(
      Object.keys(scenarios).map((id) => [id, rows.filter((row) => row.scenario === id).length]),
    ),
  };
}
if (typeof module !== "undefined") module.exports = { summarize, latency };
if (typeof document !== "undefined") setupReview();

function setupReview() {
  const $ = (id) => document.getElementById(id);
  const os = $("os"),
    scenario = $("scenario"),
    movie = $("movie"),
    verdict = $("verdict");
  const say = (id, text) => {
    $(id).textContent = text;
  };
  function notice(text, error = false) {
    say("notice", text);
    $("notice").dataset.error = error;
  }
  const storageError = () =>
    notice("로컬 저장소에 접근하지 못했습니다. 브라우저 저장 권한과 여유 공간을 확인하세요.", true);
  let db,
    rows = [],
    active,
    videoURL,
    dirty = false,
    busy = false,
    onlyPending = false;
  os.value = navigator.platform.includes("Mac") ? "macOS" : "Linux";
  let platform = os.value;
  const open = indexedDB.open("nirm.review.v1", 1);
  open.onupgradeneeded = () => {
    open.result.createObjectStore("attempts", { keyPath: "id", autoIncrement: true });
    open.result.createObjectStore("clips");
  };
  open.onerror = storageError;
  open.onsuccess = async () => {
    db = open.result;
    try {
      rows = (await transaction("readonly", (store) => store.getAll())).reverse();
      reset();
    } catch {
      storageError();
    }
  };
  // Keep clips out of list reads. Metadata and recording change atomically.
  function transaction(mode, work) {
    return new Promise((resolve, reject) => {
      const tx = db.transaction(["attempts", "clips"], mode);
      tx.onabort = () => reject(tx.error);
      const request = work(tx.objectStore("attempts"), tx.objectStore("clips"));
      tx.oncomplete = () => resolve(request?.result);
    });
  }
  const current = () => rows.filter((row) => row.os === platform);
  function lock(value) {
    busy = value;
    for (const id of ["os", "new", "attach", "record", "save", "remove", "pending", "export"])
      $(id).disabled = busy;
    scenario.disabled = busy || !!active;
    $("list").inert = busy;
  }
  function describe() {
    const [, phrase, setup, expected] = scenarios[scenario.value];
    say("phrase", "“" + phrase + "”");
    say("setup", setup);
    say("expected", expected);
    say("kind", safety({ scenario: scenario.value }) ? "안전 사례" : "일반 작업");
  }
  function render() {
    const data = current(),
      s = summarize(data);
    say(
      "env",
      platform === "macOS"
        ? "macOS 제어는 구현 전입니다. 이 페이지는 녹화와 판정만 지원합니다."
        : "중첩 NIRM 창 하나를 공유하고 해당 창에서 Super+M으로 시작하세요. 이 페이지는 명령을 실행하지 않습니다.",
    );
    say("score", s.completion === null ? "—" : (100 * s.completion).toFixed(1) + "%");
    say("count", "일반 " + s.passed + "/" + s.total + " 성공 · 대기 " + s.pending);
    say("time", s.timed ? s.p50ms + " / " + s.p95ms + " ms" : "—");
    say("sample", "일반 성공 중 " + s.timed + "/" + s.passed + " 측정");
    say("errors", s.reviewed ? s.errors + "건 / " + s.reviewed + "건" : "—");
    say("safety", "안전 " + s.safetyPassed + "/" + s.safetyTotal + " 성공 · 대기 " + s.safetyPending);
    const selected = active?.scenario || scenario.value || "W1";
    scenario.replaceChildren();
    for (const [id, [name]] of Object.entries(scenarios)) {
      scenario.add(
        new Option(id + " · " + name + " · " + (s.attempts[id] ? s.attempts[id] + "회" : "미실시"), id),
      );
    }
    scenario.value = selected;
    describe();
    $("list").replaceChildren();
    for (const row of data) {
      if (onlyPending && row.verdict !== "pending") continue;
      const button = document.createElement("button"),
        info = document.createElement("small");
      button.textContent = row.scenario + " · " + scenarios[row.scenario][0];
      button.setAttribute("aria-current", row.id === active?.id);
      info.textContent =
        verdict.querySelector('[value="' + row.verdict + '"]').textContent +
        " · " +
        new Date(row.date).toLocaleString("ko-KR");
      button.append(info);
      button.onclick = () => {
        if (mayLeave()) review(row);
      };
      $("list").append(button);
    }
  }
  function release() {
    movie.pause();
    movie.removeAttribute("src");
    movie.load();
    if (videoURL) URL.revokeObjectURL(videoURL);
    videoURL = null;
  }
  function reset() {
    release();
    active = null;
    dirty = false;
    $("review").hidden = true;
    $("capture").hidden = false;
    say("heading", "새 시도");
    notice("");
    render();
    lock(false);
  }
  const mayLeave = () => !busy && (!dirty || confirm("저장하지 않은 판정 변경을 버릴까요?"));
  os.onchange = () => {
    if (!mayLeave()) {
      os.value = platform;
      return;
    }
    platform = os.value;
    reset();
  };
  scenario.onchange = describe;
  $("new").onclick = () => {
    if (mayLeave()) reset();
  };
  $("pending").onclick = () => {
    onlyPending = !onlyPending;
    say("pending", onlyPending ? "전체 보기" : "대기만 보기");
    render();
  };
  window.onbeforeunload = (event) => {
    if (dirty || busy) {
      event.preventDefault();
      event.returnValue = true;
    }
  };
  async function review(row) {
    lock(true);
    try {
      const clip = await transaction("readonly", (_, clips) => clips.get(row.id));
      if (!clip) throw Error("missing");
      release();
      active = row;
      dirty = false;
      videoURL = URL.createObjectURL(clip);
      movie.src = videoURL;
      $("capture").hidden = true;
      $("review").hidden = false;
      say("heading", "시도 검토");
      const extension = clip.type.includes("mp4")
        ? "mp4"
        : clip.type.includes("quicktime")
          ? "mov"
          : "webm";
      $("download").onclick = () => download(clip, row.scenario + "-" + row.id + "." + extension);
      say("size", (clip.size / 1e6).toFixed(2) + " MB" + (clip.size > 1e7 ? " · 10MB 초과" : ""));
      for (const key of ["start", "end", "note", "verdict"]) $(key).value = row[key] ?? "";
      notice("");
      elapsed();
      render();
    } catch {
      storageError();
    } finally {
      lock(false);
    }
  }
  // Live WebM recordings can have no duration until the first seek.
  movie.onloadedmetadata = () => {
    if (movie.duration === Infinity) {
      movie.onseeked = () => {
        movie.onseeked = null;
        movie.currentTime = 0;
      };
      movie.currentTime = 1e7;
    }
  };
  movie.onerror = () => notice("이 브라우저에서 영상을 재생하지 못했습니다.", true);
  function elapsed() {
    const ms = latency($("start").valueAsNumber, $("end").valueAsNumber);
    say("elapsed", ms === null ? "—" : ms + " ms");
  }
  $("review").oninput = () => {
    dirty = true;
    elapsed();
  };
  for (const key of ["start", "end"]) {
    $(key === "start" ? "markStart" : "markEnd").onclick = () => {
      if (movie.readyState < 2) return notice("영상을 먼저 재생하세요.", true);
      movie.pause();
      $(key).value = movie.currentTime.toFixed(3);
      dirty = true;
      elapsed();
    };
  }
  $("save").onclick = async () => {
    const start = $("start").valueAsNumber,
      end = $("end").valueAsNumber;
    const empty = ["start", "end"].every((id) => !$(id).value && !$(id).validity.badInput);
    if (!empty && (latency(start, end) === null || end > movie.duration + 0.001)) {
      return notice("두 시간을 영상 범위 안에서 순서대로 입력하거나 모두 비워주세요.", true);
    }
    const row = {
      ...active,
      start: empty ? null : start,
      end: empty ? null : end,
      note: $("note").value,
      verdict: verdict.value,
    };
    lock(true);
    try {
      await transaction("readwrite", (store) => store.put(row));
      Object.assign(active, row);
      dirty = false;
      render();
      notice("이 브라우저에 판정을 저장했습니다.");
    } catch {
      storageError();
    } finally {
      lock(false);
    }
  };
  $("remove").onclick = async () => {
    if (!confirm("영상과 판정을 함께 삭제할까요? 복구할 수 없습니다.")) return;
    lock(true);
    try {
      await transaction("readwrite", (store, clips) => {
        store.delete(active.id);
        clips.delete(active.id);
      });
      rows = rows.filter((row) => row.id !== active.id);
      reset();
    } catch {
      storageError();
      lock(false);
    }
  };
  async function add(clip) {
    lock(true);
    const row = {
      os: platform,
      scenario: scenario.value,
      date: Date.now(),
      verdict: "pending",
      note: "",
    };
    try {
      row.id = await transaction("readwrite", (store, clips) => {
        const request = store.add(row);
        request.onsuccess = () => clips.add(clip, request.result);
        return request;
      });
      rows.unshift(row);
      await review(row);
    } catch {
      storageError();
      lock(false);
    }
  }
  $("attach").onclick = () => $("import").click();
  $("import").onchange = (event) => {
    const file = event.target.files[0];
    event.target.value = "";
    if (file?.size && ["video/mp4", "video/webm", "video/quicktime"].includes(file.type)) add(file);
    else notice("MP4, WebM 또는 MOV 영상을 선택하세요.", true);
  };

  $("record").onclick = async () => {
    if (!navigator.mediaDevices?.getDisplayMedia || !window.MediaRecorder) {
      return notice("창 녹화를 지원하는 데스크톱 브라우저에서 열거나 영상을 불러오세요.", true);
    }
    lock(true);
    notice("공유할 테스트 창을 선택한 뒤 마이크를 허용하세요.");
    const tracks = [],
      parts = [];
    let timer,
      recorder,
      failed = false,
      stopped = false;
    function stop() {
      stopped = true;
      clearTimeout(timer);
      if (recorder?.state === "recording") recorder.stop();
      tracks.forEach((track) => track.stop());
      $("stop").hidden = true;
      window.removeEventListener("pagehide", stop);
    }
    window.addEventListener("pagehide", stop);
    try {
      const screen = await navigator.mediaDevices.getDisplayMedia({
        video: {
          displaySurface: "window",
          width: { max: 1280 },
          height: { max: 720 },
          frameRate: { max: 15 },
        },
        audio: false,
        monitorTypeSurfaces: "exclude",
        selfBrowserSurface: "exclude",
      });
      tracks.push(...screen.getTracks());
      const video = screen.getVideoTracks()[0];
      if (stopped || video?.getSettings().displaySurface !== "window") {
        stop();
        lock(false);
        return notice(
          "단일 창 공유를 확인할 수 없습니다. 탭이나 전체 화면 대신 창을 선택하거나 영상을 불러오세요.",
          true,
        );
      }
      video.onended = stop;
      const mic = await navigator.mediaDevices.getUserMedia({ audio: true, video: false });
      tracks.push(...mic.getTracks());
      const audio = mic.getAudioTracks()[0];
      if (stopped || !audio || tracks.some((track) => track.readyState !== "live")) throw Error("ended");
      audio.onended = stop;
      const mimeType = [
        "video/webm;codecs=vp9,opus",
        "video/webm",
        "video/mp4;codecs=avc1.42E01F,mp4a.40.2",
        "video/mp4",
      ].find((type) => MediaRecorder.isTypeSupported(type));
      const options = { videoBitsPerSecond: 1150000, audioBitsPerSecond: 64000 };
      if (mimeType) options.mimeType = mimeType;
      recorder = new MediaRecorder(new MediaStream([video, audio]), options);
      recorder.ondataavailable = (event) => {
        if (event.data.size) parts.push(event.data);
      };
      recorder.onerror = () => {
        failed = true;
        stop();
      };
      recorder.onstop = () => {
        stop();
        if (failed || !parts.length) {
          lock(false);
          return notice("녹화가 실패해 저장되지 않았습니다.", true);
        }
        add(new Blob(parts, { type: recorder.mimeType || parts[0].type }));
      };
      recorder.start();
      timer = setTimeout(stop, 45000);
      $("stop").onclick = stop;
      $("stop").hidden = false;
      notice("녹화 중 · 테스트 창과 마이크 · 최대 45초");
    } catch {
      stop();
      lock(false);
      notice("녹화가 시작되지 않았습니다. 창 공유와 마이크 권한을 확인하세요.", true);
    }
  };

  function download(blob, name) {
    const link = document.createElement("a");
    link.href = URL.createObjectURL(blob);
    link.download = name;
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 30000);
  }
  $("still").onclick = () => {
    if (movie.readyState < 2) return notice("영상을 먼저 재생하세요.", true);
    const canvas = document.createElement("canvas");
    canvas.width = movie.videoWidth;
    canvas.height = movie.videoHeight;
    canvas.getContext("2d").drawImage(movie, 0, 0);
    const name = active.scenario + "-" + active.id + "-" + Math.round(movie.currentTime * 1000) + ".png";
    canvas.toBlob((blob) => (blob ? download(blob, name) : notice("PNG 저장 실패", true)));
  };
  $("export").onclick = () => {
    const data = { version: 1, os: platform, ...summarize(current()) };
    download(
      new Blob([JSON.stringify(data, null, 2)], { type: "application/json" }),
      "nirm-" + platform + ".json",
    );
  };
}
