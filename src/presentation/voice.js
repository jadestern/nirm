function voiceState(state,label){
 const box=root.querySelector('.voice');
 if(!box)return;
 box.dataset.state=state;
 const action=['paused','off'].includes(state)?'듣기 재개':'듣기 중지';
 box.dataset.a=box.dataset.voice=box.title=action;
 if(state!=='speech')levels.fill(0);
 box.querySelector('[role=status]').textContent=label;
 for(const bar of box.querySelectorAll('i'))bar.style.removeProperty('height');
}
const levels=Array(13).fill(0);
function voiceLevel(v){
 levels.shift();levels.push(v);
 root.querySelectorAll('.meter i').forEach((bar,i)=>bar.style.height=(3+21*levels[i])+'px');
}
