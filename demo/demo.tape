# Records demo.gif. Needs: docker compose up -d (compose.yaml), ollama create doclytics-demo -f Modelfile,
# cargo build --release, vhs. Run from this directory: vhs demo.tape
Output demo.gif
Set Shell bash
Set FontSize 14
Set Width 1200
Set Height 500
Set Framerate 15
Set Padding 16
Set TypingSpeed 40ms

Hide
Type "export PS1='$ ' PATH=$PWD/../target/release:$PATH DOCLYTICS_EXTRACT_TAGS=off DOCLYTICS_EXTRACT_DOCUMENT_TYPE=off DOCLYTICS_EXTRACT_CORRESPONDENT=off" Enter
Type 'eval "$(./setup.sh)" && clear' Enter
Sleep 3s
Show

Type "./fields.sh" Enter
Sleep 2s
Type "OLLAMA_MODEL=doclytics-demo doclytics" Enter
Wait+Screen@60s /successfully updated|ERRO/
Sleep 2s
Type "./fields.sh" Enter
Sleep 5s
