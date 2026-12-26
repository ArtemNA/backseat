// A QR code as an SVG picture (ISO/IEC 18004: bytes, level M, any size); "" when `text` is too long
// for one. The invite's page draws it: the server is not told what is after the "#" of its address.
function qrSvg(text){
  var data=Array.from(new TextEncoder().encode(text)),v=0,i,j,n;
  // By version from 1: check bytes of a block, and blocks.
  var CHECK=[10,16,26,18,24,16,18,22,22,26,30,22,22,24,24,28,28,26,26,26,26],BLOCKS=[1,1,1,2,2,4,4,4,5,5,5,8,9,9,10,10,11,13,14,16,17];
  // Dots left for bytes once the marks are drawn.
  var bytes=function(v){var a=v>1?Math.floor(v/7)+2:0,n=(16*v+128)*v+64;if(a)n-=(25*a-10)*a-55;if(v>6)n-=36;return n>>3};
  var room=function(v){return bytes(v)-CHECK[v-1]*BLOCKS[v-1]};
  do{if(++v>CHECK.length)return""}while(data.length+(v>9?3:2)>room(v));

  // The bytes with their length before them, all shifted by the 4 bits of "bytes follow".
  var said=[4].concat(v>9?[data.length>>12,data.length>>8&15]:[],[data.length>>4&15,data.length&15]);
  data.forEach(function(b){said.push(b>>4,b&15)});
  said.push(0);
  for(var words=[],i=0;i<said.length;i+=2)words.push(said[i]<<4|said[i+1]);
  for(i=0;words.length<room(v);i++)words.push(i%2?17:236);

  // Reed-Solomon check bytes, over GF(256) by 0x11d.
  var times=function(a,b){for(var r=0,i=7;i>=0;i--)r=r<<1^(r>>7)*285^(b>>i&1)*a;return r};
  var check=CHECK[v-1],blocks=BLOCKS[v-1],by=[1],root=1;
  for(i=0;i<check;i++){by.push(0);for(j=by.length-1;j>0;j--)by[j]^=times(by[j-1],root);root=times(root,2)}
  var short=Math.floor(room(v)/blocks),long=room(v)%blocks,parts=[],at=0;
  for(i=0;i<blocks;i++){
    var part=words.slice(at,at+=short+(i>=blocks-long?1:0)),rest=part.concat(new Array(check).fill(0));
    for(j=0;j<part.length;j++)for(n=1,root=rest[j];n<=check;n++)rest[j+n]^=times(by[n],root);
    parts.push([part,rest.slice(part.length)]);
  }
  var all=[];
  [0,1].forEach(function(k){for(var j=0;j<=short+check;j++)parts.forEach(function(p){if(j<p[k].length)all.push(p[k][j])})});

  // The marks. `dark[y][x]`: true or false once it is one, else undefined.
  var size=17+4*v,dark=Array.from({length:size},function(){return[]});
  var put=function(x,y,on){if(x>=0&&y>=0&&x<size&&y<size)dark[y][x]=!!on};
  var square=function(cx,cy,r,light){for(var y=-r;y<=r;y++)for(var x=-r;x<=r;x++)put(cx+x,cy+y,light.indexOf(Math.max(Math.abs(x),Math.abs(y)))<0)};
  for(i=0;i<size;i++){put(6,i,i%2<1);put(i,6,i%2<1)}
  [[3,3],[size-4,3],[3,size-4]].forEach(function(c){square(c[0],c[1],4,[2,4])});
  if(v>1){
    var many=Math.floor(v/7)+2,step=Math.ceil((size-13)/(many*2-2))*2,places=[6];
    for(i=many-2;i>=0;i--)places.push(size-7-i*step);
    places.forEach(function(x,a){places.forEach(function(y,b){if(!(a+b<1||a<1&&b>many-2||b<1&&a>many-2))square(x,y,2,[1])})});
  }
  if(v>6){for(n=v,i=0;i<12;i++)n=n<<1^(n>>11)*7973;n|=v<<12;for(i=0;i<18;i++){put(size-11+i%3,Math.floor(i/3),n>>i&1);put(Math.floor(i/3),size-11+i%3,n>>i&1)}}
  // Level M is 0: the mask alone, with its check bits.
  var kind=function(mask){
    for(var r=mask,i=0;i<10;i++)r=r<<1^(r>>9)*1335;
    r=(mask<<10|r)^21522;
    for(i=0;i<15;i++){
      put(8,i<6?i:i<8?i+1:size-15+i,r>>i&1);
      put(i<8?size-1-i:i<9?7:14-i,8,r>>i&1);
    }
    put(8,size-8,1);
  };
  kind(0);

  // The bytes go up and down in pairs of columns, from the right, past the marks.
  var free=dark.map(function(row){return Array.from({length:size},function(_,x){return row[x]===undefined})}),up=true,x,y;
  for(i=0,x=size-1;x>0;x-=2,up=!up){
    if(x===6)x--;
    for(j=0;j<size;j++)for(n=0;n<2;n++){y=up?size-1-j:j;if(free[y][x-n]){put(x-n,y,all[i>>3]>>7-i%8&1);i++}}
  }

  // The mask that leaves the fewest shapes a reader could stumble on.
  var MASKS=[function(x,y){return(x+y)%2},function(x,y){return y%2},function(x){return x%3},function(x,y){return(x+y)%3},function(x,y){return(Math.floor(x/3)+Math.floor(y/2))%2},function(x,y){return x*y%2+x*y%3},function(x,y){return(x*y%2+x*y%3)%2},function(x,y){return((x+y)%2+x*y%3)%2}];
  var turn=function(m){for(var y=0;y<size;y++)for(var x=0;x<size;x++)if(free[y][x]&&!MASKS[m](x,y))dark[y][x]=!dark[y][x]};
  var bad=function(){
    for(var sum=0,on=0,y=0;y<size;y++){
      for(var row="",column="",x=0;x<size;x++){
        row+=+dark[y][x];column+=+dark[x][y];on+=dark[y][x];
        if(x&&y&&dark[y][x]===dark[y-1][x]&&dark[y][x]===dark[y][x-1]&&dark[y][x]===dark[y-1][x-1])sum+=3;
      }
      [row,column].forEach(function(line){
        (line.match(/0{5,}|1{5,}/g)||[]).forEach(function(run){sum+=run.length-2});
        sum+=40*(line.match(/0000(?=1011101)|1011101(?=0000)/g)||[]).length;
      });
    }
    return sum+10*Math.floor(Math.abs(on*20/size/size-10));
  };
  var best=0,least=Infinity;
  for(i=0;i<8;i++){kind(i);turn(i);n=bad();turn(i);if(n<least){least=n;best=i}}
  kind(best);turn(best);

  // The light edge a reader needs is 4 dots; a run of dark dots is one shape: no seams in it.
  var dots="",side=size+8;
  dark.forEach(function(row,y){for(var x=0;x<size;x+=n){for(n=1;x+n<size&&row[x+n]===row[x];)n++;if(row[x])dots+="M"+(x+4)+" "+(y+4)+"h"+n+"v1h-"+n+"z"}});
  return'<svg viewBox="0 0 '+side+" "+side+'" shape-rendering="crispEdges" role="img" aria-label="QR"><path fill="#fff" d="M0 0h'+side+"v"+side+'H0z"/><path d="'+dots+'"/></svg>';
}
