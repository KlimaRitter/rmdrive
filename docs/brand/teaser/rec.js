// Renders the teaser's intro and outro cards as frames in ./intro and ./outro
// (Playwright, fake clock so every frame is exact).  The teaser is then the
// intro, the previous teaser's footage from 2.0 to 12.75 s, and the outro,
// with the old audio moved by 0.9 s (OLD = the teaser before the new logo):
//   ffmpeg -framerate 30 -i intro/%04d.png -ss 2.0 -to 12.75 -i OLD.mp4 \
//     -framerate 30 -i outro/%04d.png -i OLD.mp4 -filter_complex "
//     [0:v]format=yuv420p,setpts=PTS-STARTPTS[a];[1:v]format=yuv420p,setpts=PTS-STARTPTS,fps=30[b];
//     [2:v]format=yuv420p,setpts=PTS-STARTPTS[c];
//     [a][b]xfade=transition=fade:duration=0.5:offset=2.9[ab];[ab][c]xfade=transition=fade:duration=0.4:offset=13.25[v];
//     [3:a]adelay=900|900,atrim=0:16.85,afade=t=out:st=16.15:d=0.7[aout]" \
//     -map "[v]" -map "[aout]" -c:v libx264 -crf 20 -pix_fmt yuv420p -c:a aac -b:a 128k -movflags +faststart teaser.mp4
const {chromium}=require('playwright');const fs=require('fs');
(async()=>{const b=await chromium.launch();
for(const [mode,dur] of [['intro',3.4],['outro',3.6]]){
 const dir=__dirname+'/'+mode; fs.rmSync(dir,{recursive:true,force:true});fs.mkdirSync(dir);
 const ctx=await b.newContext({viewport:{width:1920,height:1080}});const p=await ctx.newPage();
 await p.clock.install({time:0}); await p.clock.pauseAt(1000);
 await p.goto('file://'+__dirname+'/card.html#'+mode);
 await p.evaluate(()=>document.fonts.ready);
 for(let i=0;i<dur*30;i++){await p.screenshot({path:`${dir}/${String(i).padStart(4,'0')}.png`});await p.clock.runFor(1000/30);}
 await ctx.close();}
await b.close();})();
