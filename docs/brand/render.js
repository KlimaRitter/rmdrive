// Renders docs/brand/rmdrive-wortmarke-{hell,dunkel}.{gif,mp4} from animation.html.
// Needs Playwright (Chromium) and ffmpeg:  node docs/brand/render.js
const {chromium}=require('playwright');const fs=require('fs');const path=require('path');const {execFileSync}=require('child_process');
const dir=__dirname, fps=30, dur=4.5;
(async()=>{const b=await chromium.launch();
for(const [name,bg,fg,line] of [['hell','#ffffff','#241f31','#c0bfbc'],['dunkel','#0d1117','#f6f5f4','#5e5c64']]){
  const tmp=fs.mkdtempSync('/tmp/rmdrive-frames-');
  const p=await b.newPage({viewport:{width:990,height:360}});
  await p.goto('file://'+path.join(dir,'animation.html'));
  await p.addStyleTag({content:`:root{--bg:${bg};--fg:${fg};--line:${line}}`});
  await p.evaluate(()=>document.fonts.ready); await p.evaluate(()=>setup('b'));
  for(let i=0;i<fps*dur;i++){await p.evaluate(t=>frame(t),i/fps);await p.screenshot({path:`${tmp}/${String(i).padStart(4,'0')}.png`});}
  const inp=['-loglevel','error','-y','-framerate',String(fps),'-i',`${tmp}/%04d.png`];
  execFileSync('ffmpeg',[...inp,'-vf','scale=660:-1:flags=lanczos,split[a][b];[a]palettegen=stats_mode=full[p];[b][p]paletteuse=dither=none','-loop','0',path.join(dir,`rmdrive-wortmarke-${name}.gif`)]);
  execFileSync('ffmpeg',[...inp,'-c:v','libx264','-pix_fmt','yuv420p','-crf','16',path.join(dir,`rmdrive-wortmarke-${name}.mp4`)]);
  fs.rmSync(tmp,{recursive:true});
}
await b.close();})();
