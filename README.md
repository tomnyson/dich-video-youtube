# ytdich — dịch & lồng tiếng video YouTube Anh → Việt (Forex)

Chạy **hoàn toàn trên máy**:
- **Dịch:** model Ollama local (mặc định `gemma3:12b`). Không giới hạn, không cần API key.
- **Lồng tiếng:** VieNeu-TTS chạy trên GPU Mac.

Mạng chỉ cần để tải video và phụ đề từ YouTube.

- Tiếng gốc bị **tắt hẳn**: video chỉ còn track tiếng Việt. Hình được copy nguyên, không encode lại.
- **Thuật ngữ Forex giữ nguyên tiếng Anh** (pip, lot, spread, stop loss, take profit, EURUSD…), theo [glossary.txt](glossary.txt).
- **Nội dung không đổi**:
  - Dịch từng câu, không tóm tắt.
  - Câu nào thiếu thuật ngữ, quá ngắn, không phải tiếng Việt hoặc lẫn tiếng Trung thì bị dịch lại.
  - Không câu nào bị cắt: câu dài được đọc nhanh hơn (tối đa 1.5x) hoặc lùi sang khoảng trống kế tiếp.
- Chọn giọng **nam** (Minh Đức) hoặc **nữ** (Mai Anh), hoặc bất kỳ giọng VieNeu nào bằng `--ten-giong`.

## Cài đặt (một lần)

```bash
./setup-tts.sh
```

Lệnh này cài yt-dlp, ffmpeg, ollama, VieNeu-TTS (`.venv-tts`), tải model dịch rồi build tool.

## Dùng

**Dán link** (dễ nhất):

```bash
./target/release/ytdich
```

1. Tool hỏi link YouTube. Nếu clipboard đang có link YouTube, chỉ cần bấm Enter.
2. Chọn giọng: 1 = nữ, 2 = nam.
3. Tool tải về và dịch luôn.
4. Xong một video, tool hỏi link tiếp. Gõ `q` để thoát.

**Một lệnh**:

```bash
./target/release/ytdich "https://youtu.be/D1YjpXDAG-c" --giong nam
./target/release/ytdich "<link>" --ten-giong "Thùy Dung"     # giọng VieNeu khác
./target/release/ytdich "<link>" -m qwen2.5:7b               # model nhỏ hơn: dịch nhanh hơn, kém mượt hơn
```

Kết quả nằm trong `output/`:
- `<tên>.vi.mp4`: video lồng tiếng Việt.
- `<tên>.vi.srt` và `<tên>.en.srt`: phụ đề để đối chiếu nội dung.

Bản dịch và giọng đọc được cache trong `.ytdich-cache/`, nên chạy lại cùng video sẽ rất nhanh.

## Tuỳ chọn

| Cờ | Mặc định | Ý nghĩa |
|---|---|---|
| `--giong nam\|nu` | hỏi / nu | giọng đọc |
| `--ten-giong "<tên>"` | | giọng VieNeu cụ thể (25 giọng, vd Thùy Dung, Quang Sơn, Thái Sơn) |
| `-m, --model` | `gemma3:12b` | model Ollama để dịch |
| `-o, --out` | `output` | thư mục kết quả |
| `--glossary <file>` | | thêm thuật ngữ riêng (mỗi dòng một thuật ngữ) |
| `--jobs` | 8 | số request dịch song song |
| `--tts-device mps\|cpu` | mps | VieNeu chạy GPU hay CPU |
| `--tts-batch` | 48 | số câu VieNeu đọc mỗi lượt GPU |
| `--max-tempo` | 1.5 | tốc độ đọc nhanh tối đa khi câu Việt dài hơn chỗ trống |

Biến môi trường:
- `VIENEU_PYTHON`: Python có cài `vieneu`, nếu không dùng `.venv-tts`.
- `OLLAMA_HOST`: địa chỉ server Ollama.

## Tốc độ

Tool tự bật `ollama serve` với 8 luồng song song (`OLLAMA_NUM_PARALLEL=8`), nhanh hơn khoảng 5 lần so với mặc định. Nếu Ollama đã chạy sẵn với 1 luồng, hãy tắt nó đi để tool tự bật.

Dịch xong, tool giải phóng model khỏi GPU trước khi lồng tiếng. Nếu không, hai model tranh GPU và chậm hơn khoảng 3.5 lần.

## Giới hạn

- Video phải có phụ đề tiếng Anh, kể cả phụ đề tự động. Hầu hết video tiếng Anh đều có.
- Chất lượng dịch phụ thuộc model local. `gemma3:12b` tốt hơn rõ rệt so với `qwen2.5:7b`.
# dich-video-youtube
