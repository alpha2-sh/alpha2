# Speech fixture

`speech.wav` contains six phrases (16 kHz, mono, 16-bit PCM) from the public-domain LibriVox recording of Sun Tzu's "The Art of War", chapters 3 and 4. `speech.json` records the source file and each phrase's cut points (taken at quiet boundaries with no internal pause of 180 ms or longer). Tests insert silences of known lengths between the phrases so speech intervals are known by construction.
