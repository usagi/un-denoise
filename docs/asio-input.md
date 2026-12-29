# Optional ASIO input / ASIO入力（開発版）

通常起動、設定復元、機器再接続はWASAPI。ASIOの自動再起動は行わない。停止中に限り、保存済みマイク経路に対して一回だけ明示起動できる。配信中の復帰は音切れを招くため、配信終了後に停止を確認してから操作する。

The normal start, settings restore and device reconnect paths use WASAPI. An explicit ASIO attempt applies once to the saved microphone route. The service rejects it while running. Stop streaming before switching back, as driver initialization can interrupt shared audio.

1. Configure the saved WASAPI microphone and output. Verify the adapter selects the **same physical microphone and channel**. Set UNDENOISE_ASIO_INPUT_ID in the service environment to the exact saved capture endpoint ID. This binding is an operator assertion, not device discovery.
2. Install a trusted compatible undenoise-asio.exe beside the service. No ASIO driver or adapter is bundled. The service runs it with arguments 80 engine and consumes stdout as 48 kHz mono blocks of 480 finite little-endian f32 samples following an 8-byte timestamp. The service uses local arrival time for freshness. Standard input is closed. Never substitute an arbitrary executable.
3. With the route stopped, run undenoise-service start-asio. Check status.input_mode via undenoise-service status. Use stop and wait for the stopped state before another explicit start-asio. A normal start always selects WASAPI.

独立アダプターは別途必要。同じマイクとチャンネルを指定し、保存済み入力IDをサービス環境の UNDENOISE_ASIO_INPUT_ID に設定する。対応アダプターをサービスと同じ場所に設置し、停止中に undenoise-service start-asio を実行する。IDは利用者の指定で、物理入力の一致は自動検証されない。

|input_mode|Meaning / 意味|
|---|---|
|wasapi|Default / 標準|
|asio_starting|Starting / 準備中|
|asio|ASIO input on the WASAPI clock / WASAPI周期でASIO入力を使用|
|wasapi_gap|Temporary shortage, WASAPI used / 一時的な不足をWASAPIで補う|
|wasapi_fallback|Latched fallback / 手動復帰までWASAPIに退避|

The adapter primes before shared devices open. If disconnected, malformed or stalled for 35 ms after activation, it is retired. A short missing block uses the standby sample. No audio can be supplied while both inputs are unavailable. This implementation does not guarantee sample alignment or lower latency.

ASIOの初期化後に共有機器を開く。切断、入力形式異常、稼働後35ms以上の停止で退避する。両入力が同時に止まる区間の原音は復元できない。サンプル単位の整列や低遅延化は保証しない。
