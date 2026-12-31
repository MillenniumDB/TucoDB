// sigma.js 4 and graphology, bundled by ui/scripts/vendor.mjs. MIT license: see LICENSE next to this file.
// sigma@4.1.4 @sigma/node-piechart@4.0.1 @sigma/node-border@4.0.1 graphology@0.26.0
var ds=Object.create;var ur=Object.defineProperty;var cs=Object.getOwnPropertyDescriptor;var hs=Object.getOwnPropertyNames;var fs=Object.getPrototypeOf,gs=Object.prototype.hasOwnProperty;var dr=(n,a)=>()=>{try{return a||n((a={exports:{}}).exports,a),a.exports}catch(t){throw a=0,t}};var vs=(n,a,t,e)=>{if(a&&typeof a=="object"||typeof a=="function")for(let r of hs(a))!gs.call(n,r)&&r!==t&&ur(n,r,{get:()=>a[r],enumerable:!(e=cs(a,r))||e.enumerable});return n};var Ce=(n,a,t)=>(t=n!=null?ds(fs(n)):{},vs(a||!n||!n.__esModule?ur(t,"default",{value:n,enumerable:!0}):t,n));var Qe=dr((Nc,ha)=>{"use strict";var dt=typeof Reflect=="object"?Reflect:null,Er=dt&&typeof dt.apply=="function"?dt.apply:function(a,t,e){return Function.prototype.apply.call(a,t,e)},dn;dt&&typeof dt.ownKeys=="function"?dn=dt.ownKeys:Object.getOwnPropertySymbols?dn=function(a){return Object.getOwnPropertyNames(a).concat(Object.getOwnPropertySymbols(a))}:dn=function(a){return Object.getOwnPropertyNames(a)};function Rs(n){console&&console.warn&&console.warn(n)}var Rr=Number.isNaN||function(a){return a!==a};function ee(){ee.init.call(this)}ha.exports=ee;ha.exports.once=Cs;ee.EventEmitter=ee;ee.prototype._events=void 0;ee.prototype._eventsCount=0;ee.prototype._maxListeners=void 0;var Ar=10;function cn(n){if(typeof n!="function")throw new TypeError('The "listener" argument must be of type Function. Received type '+typeof n)}Object.defineProperty(ee,"defaultMaxListeners",{enumerable:!0,get:function(){return Ar},set:function(n){if(typeof n!="number"||n<0||Rr(n))throw new RangeError('The value of "defaultMaxListeners" is out of range. It must be a non-negative number. Received '+n+".");Ar=n}});ee.init=function(){(this._events===void 0||this._events===Object.getPrototypeOf(this)._events)&&(this._events=Object.create(null),this._eventsCount=0),this._maxListeners=this._maxListeners||void 0};ee.prototype.setMaxListeners=function(a){if(typeof a!="number"||a<0||Rr(a))throw new RangeError('The value of "n" is out of range. It must be a non-negative number. Received '+a+".");return this._maxListeners=a,this};function Dr(n){return n._maxListeners===void 0?ee.defaultMaxListeners:n._maxListeners}ee.prototype.getMaxListeners=function(){return Dr(this)};ee.prototype.emit=function(a){for(var t=[],e=1;e<arguments.length;e++)t.push(arguments[e]);var r=a==="error",i=this._events;if(i!==void 0)r=r&&i.error===void 0;else if(!r)return!1;if(r){var o;if(t.length>0&&(o=t[0]),o instanceof Error)throw o;var s=new Error("Unhandled error."+(o?" ("+o.message+")":""));throw s.context=o,s}var l=i[a];if(l===void 0)return!1;if(typeof l=="function")Er(l,this,t);else for(var u=l.length,d=Fr(l,u),e=0;e<u;++e)Er(d[e],this,t);return!0};function wr(n,a,t,e){var r,i,o;if(cn(t),i=n._events,i===void 0?(i=n._events=Object.create(null),n._eventsCount=0):(i.newListener!==void 0&&(n.emit("newListener",a,t.listener?t.listener:t),i=n._events),o=i[a]),o===void 0)o=i[a]=t,++n._eventsCount;else if(typeof o=="function"?o=i[a]=e?[t,o]:[o,t]:e?o.unshift(t):o.push(t),r=Dr(n),r>0&&o.length>r&&!o.warned){o.warned=!0;var s=new Error("Possible EventEmitter memory leak detected. "+o.length+" "+String(a)+" listeners added. Use emitter.setMaxListeners() to increase limit");s.name="MaxListenersExceededWarning",s.emitter=n,s.type=a,s.count=o.length,Rs(s)}return n}ee.prototype.addListener=function(a,t){return wr(this,a,t,!1)};ee.prototype.on=ee.prototype.addListener;ee.prototype.prependListener=function(a,t){return wr(this,a,t,!0)};function Ds(){if(!this.fired)return this.target.removeListener(this.type,this.wrapFn),this.fired=!0,arguments.length===0?this.listener.call(this.target):this.listener.apply(this.target,arguments)}function Lr(n,a,t){var e={fired:!1,wrapFn:void 0,target:n,type:a,listener:t},r=Ds.bind(e);return r.listener=t,e.wrapFn=r,r}ee.prototype.once=function(a,t){return cn(t),this.on(a,Lr(this,a,t)),this};ee.prototype.prependOnceListener=function(a,t){return cn(t),this.prependListener(a,Lr(this,a,t)),this};ee.prototype.removeListener=function(a,t){var e,r,i,o,s;if(cn(t),r=this._events,r===void 0)return this;if(e=r[a],e===void 0)return this;if(e===t||e.listener===t)--this._eventsCount===0?this._events=Object.create(null):(delete r[a],r.removeListener&&this.emit("removeListener",a,e.listener||t));else if(typeof e!="function"){for(i=-1,o=e.length-1;o>=0;o--)if(e[o]===t||e[o].listener===t){s=e[o].listener,i=o;break}if(i<0)return this;i===0?e.shift():ws(e,i),e.length===1&&(r[a]=e[0]),r.removeListener!==void 0&&this.emit("removeListener",a,s||t)}return this};ee.prototype.off=ee.prototype.removeListener;ee.prototype.removeAllListeners=function(a){var t,e,r;if(e=this._events,e===void 0)return this;if(e.removeListener===void 0)return arguments.length===0?(this._events=Object.create(null),this._eventsCount=0):e[a]!==void 0&&(--this._eventsCount===0?this._events=Object.create(null):delete e[a]),this;if(arguments.length===0){var i=Object.keys(e),o;for(r=0;r<i.length;++r)o=i[r],o!=="removeListener"&&this.removeAllListeners(o);return this.removeAllListeners("removeListener"),this._events=Object.create(null),this._eventsCount=0,this}if(t=e[a],typeof t=="function")this.removeListener(a,t);else if(t!==void 0)for(r=t.length-1;r>=0;r--)this.removeListener(a,t[r]);return this};function Cr(n,a,t){var e=n._events;if(e===void 0)return[];var r=e[a];return r===void 0?[]:typeof r=="function"?t?[r.listener||r]:[r]:t?Ls(r):Fr(r,r.length)}ee.prototype.listeners=function(a){return Cr(this,a,!0)};ee.prototype.rawListeners=function(a){return Cr(this,a,!1)};ee.listenerCount=function(n,a){return typeof n.listenerCount=="function"?n.listenerCount(a):Pr.call(n,a)};ee.prototype.listenerCount=Pr;function Pr(n){var a=this._events;if(a!==void 0){var t=a[n];if(typeof t=="function")return 1;if(t!==void 0)return t.length}return 0}ee.prototype.eventNames=function(){return this._eventsCount>0?dn(this._events):[]};function Fr(n,a){for(var t=new Array(a),e=0;e<a;++e)t[e]=n[e];return t}function ws(n,a){for(;a+1<n.length;a++)n[a]=n[a+1];n.pop()}function Ls(n){for(var a=new Array(n.length),t=0;t<a.length;++t)a[t]=n[t].listener||n[t];return a}function Cs(n,a){return new Promise(function(t,e){function r(o){n.removeListener(a,i),e(o)}function i(){typeof n.removeListener=="function"&&n.removeListener("error",r),t([].slice.call(arguments))}kr(n,a,i,{once:!0}),a!=="error"&&Ps(n,r,{once:!0})})}function Ps(n,a,t){typeof n.on=="function"&&kr(n,"error",a,t)}function kr(n,a,t,e){if(typeof n.on=="function")e.once?n.once(a,t):n.on(a,t);else if(typeof n.addEventListener=="function")n.addEventListener(a,function r(i){e.once&&n.removeEventListener(a,r),t(i)});else throw new TypeError('The "emitter" argument must be of type EventEmitter. Received type '+typeof n)}});var _n=dr((Vc,ai)=>{ai.exports=function(a){return a!==null&&typeof a=="object"&&typeof a.addUndirectedEdgeWithKey=="function"&&typeof a.dropNode=="function"&&typeof a.multi=="boolean"}});function tn(n,a){(a==null||a>n.length)&&(a=n.length);for(var t=0,e=Array(a);t<a;t++)e[t]=n[t];return e}function an(n,a){if(n){if(typeof n=="string")return tn(n,a);var t={}.toString.call(n).slice(8,-1);return t==="Object"&&n.constructor&&(t=n.constructor.name),t==="Map"||t==="Set"?Array.from(n):t==="Arguments"||/^(?:Ui|I)nt(?:8|16|32)(?:Clamped)?Array$/.test(t)?tn(n,a):void 0}}function ps(n,a){var t=n==null?null:typeof Symbol<"u"&&n[Symbol.iterator]||n["@@iterator"];if(Array.isArray(n)&&(t==null||t===(typeof Symbol<"u"&&[][Symbol.iterator])||t===[]["@@iterator"]))return n;if(t!=null){var e,r,i,o,s=[],l=!0,u=!1;try{if(i=(t=t.call(n)).next,a===0){if(Object(t)!==t)return;l=!1}else for(;!(l=(e=i.call(t)).done)&&(s.push(e.value),s.length!==a);l=!0);}catch(d){u=!0,r=d}finally{try{if(!l&&t.return!=null&&(o=t.return(),Object(o)!==o))return}finally{if(u)throw r}}return s}}function ms(){throw new TypeError(`Invalid attempt to destructure non-iterable instance.
In order to be iterable, non-array objects must have a [Symbol.iterator]() method.`)}function Z(n,a){return ps(n,a)||an(n,a)||ms()}function M(n,a){var t=typeof Symbol<"u"&&n[Symbol.iterator]||n["@@iterator"];if(!t){if(Array.isArray(n)||(t=an(n))||a&&n&&typeof n.length=="number"){t&&(n=t);var e=0,r=function(){};return{s:r,n:function(){return e>=n.length?{done:!0}:{done:!1,value:n[e++]}},e:function(l){throw l},f:r}}throw new TypeError(`Invalid attempt to iterate non-iterable instance.
In order to be iterable, non-array objects must have a [Symbol.iterator]() method.`)}var i,o=!0,s=!1;return{s:function(){t=t.call(n)},n:function(){var l=t.next();return o=l.done,l},e:function(l){s=!0,i=l},f:function(){try{if(!o&&t.return!=null){var l=t.return();if(Object(l)!==l)throw TypeError("iterator result is not an object")}}finally{if(s)throw i}}}}function oa(n,a){return a||(a=n.slice(0)),Object.freeze(Object.defineProperties(n,{raw:{value:Object.freeze(a)}}))}function ce(){return Float32Array.of(1,0,0,0,1,0,0,0,1)}function Lt(n,a,t){return n[0]=a,n[4]=typeof t=="number"?t:a,n}function ra(n,a){var t=Math.sin(a),e=Math.cos(a);return n[0]=e,n[1]=t,n[3]=-t,n[4]=e,n}function ia(n,a,t){return n[6]=a,n[7]=t,n}function Pe(n,a){var t=n[0],e=n[1],r=n[2],i=n[3],o=n[4],s=n[5],l=n[6],u=n[7],d=n[8],c=a[0],f=a[1],h=a[2],v=a[3],p=a[4],m=a[5],g=a[6],b=a[7],y=a[8];return n[0]=c*t+f*i+h*l,n[1]=c*e+f*o+h*u,n[2]=c*r+f*s+h*d,n[3]=v*t+p*i+m*l,n[4]=v*e+p*o+m*u,n[5]=v*r+p*s+m*d,n[6]=g*t+b*i+y*l,n[7]=g*e+b*o+y*u,n[8]=g*r+b*s+y*d,n}function rn(n,a){var t=Math.cos(a),e=Math.sin(a);return{x:t*n.x+e*n.y,y:-e*n.x+t*n.y}}function Ye(n,a){var t=arguments.length>2&&arguments[2]!==void 0?arguments[2]:1,e=n[0],r=n[1],i=n[3],o=n[4],s=n[6],l=n[7],u=a.x,d=a.y;return{x:u*e+d*i+s*t,y:u*r+d*o+l*t}}function gr(n,a){var t=n.height/n.width,e=a.height/a.width;return t<1&&e>1||t>1&&e<1?1:Math.min(Math.max(e,1/e),Math.max(1/t,t))}function Fe(n,a,t,e,r){var i=n.angle,o=n.ratio,s=n.x,l=n.y,u=a.width,d=a.height,c=ce(),f=Math.min(u,d)-2*e,h=gr(a,t);return r?(Pe(c,ia(ce(),s,l)),Pe(c,Lt(ce(),o)),Pe(c,ra(ce(),i)),Pe(c,Lt(ce(),u/f/2/h,d/f/2/h))):(Pe(c,Lt(ce(),2*(f/u)*h,2*(f/d)*h)),Pe(c,ra(ce(),-i)),Pe(c,Lt(ce(),1/o)),Pe(c,ia(ce(),-s,-l))),c}function sa(n,a,t){var e=Ye(n,{x:Math.cos(a.angle),y:Math.sin(a.angle)},0),r=e.x,i=e.y;return 1/Math.sqrt(Math.pow(r,2)+Math.pow(i,2))/t.width}function on(n,a,t,e,r){var i=Math.floor(a/r*e),o=Math.floor(n.drawingBufferHeight/r-t/r*e);return[i,o]}var cr,hr,fr,lt={black:"#000000",silver:"#C0C0C0",gray:"#808080",grey:"#808080",white:"#FFFFFF",maroon:"#800000",red:"#FF0000",purple:"#800080",fuchsia:"#FF00FF",green:"#008000",lime:"#00FF00",olive:"#808000",yellow:"#FFFF00",navy:"#000080",blue:"#0000FF",teal:"#008080",aqua:"#00FFFF",darkblue:"#00008B",mediumblue:"#0000CD",darkgreen:"#006400",darkcyan:"#008B8B",deepskyblue:"#00BFFF",darkturquoise:"#00CED1",mediumspringgreen:"#00FA9A",springgreen:"#00FF7F",cyan:"#00FFFF",midnightblue:"#191970",dodgerblue:"#1E90FF",lightseagreen:"#20B2AA",forestgreen:"#228B22",seagreen:"#2E8B57",darkslategray:"#2F4F4F",darkslategrey:"#2F4F4F",limegreen:"#32CD32",mediumseagreen:"#3CB371",turquoise:"#40E0D0",royalblue:"#4169E1",steelblue:"#4682B4",darkslateblue:"#483D8B",mediumturquoise:"#48D1CC",indigo:"#4B0082",darkolivegreen:"#556B2F",cadetblue:"#5F9EA0",cornflowerblue:"#6495ED",rebeccapurple:"#663399",mediumaquamarine:"#66CDAA",dimgray:"#696969",dimgrey:"#696969",slateblue:"#6A5ACD",olivedrab:"#6B8E23",slategray:"#708090",slategrey:"#708090",lightslategray:"#778899",lightslategrey:"#778899",mediumslateblue:"#7B68EE",lawngreen:"#7CFC00",chartreuse:"#7FFF00",aquamarine:"#7FFFD4",skyblue:"#87CEEB",lightskyblue:"#87CEFA",blueviolet:"#8A2BE2",darkred:"#8B0000",darkmagenta:"#8B008B",saddlebrown:"#8B4513",darkseagreen:"#8FBC8F",lightgreen:"#90EE90",mediumpurple:"#9370DB",darkviolet:"#9400D3",palegreen:"#98FB98",darkorchid:"#9932CC",yellowgreen:"#9ACD32",sienna:"#A0522D",brown:"#A52A2A",darkgray:"#A9A9A9",darkgrey:"#A9A9A9",lightblue:"#ADD8E6",greenyellow:"#ADFF2F",paleturquoise:"#AFEEEE",lightsteelblue:"#B0C4DE",powderblue:"#B0E0E6",firebrick:"#B22222",darkgoldenrod:"#B8860B",mediumorchid:"#BA55D3",rosybrown:"#BC8F8F",darkkhaki:"#BDB76B",mediumvioletred:"#C71585",indianred:"#CD5C5C",peru:"#CD853F",chocolate:"#D2691E",tan:"#D2B48C",lightgray:"#D3D3D3",lightgrey:"#D3D3D3",thistle:"#D8BFD8",orchid:"#DA70D6",goldenrod:"#DAA520",palevioletred:"#DB7093",crimson:"#DC143C",gainsboro:"#DCDCDC",plum:"#DDA0DD",burlywood:"#DEB887",lightcyan:"#E0FFFF",lavender:"#E6E6FA",darksalmon:"#E9967A",violet:"#EE82EE",palegoldenrod:"#EEE8AA",lightcoral:"#F08080",khaki:"#F0E68C",aliceblue:"#F0F8FF",honeydew:"#F0FFF0",azure:"#F0FFFF",sandybrown:"#F4A460",wheat:"#F5DEB3",beige:"#F5F5DC",whitesmoke:"#F5F5F5",mintcream:"#F5FFFA",ghostwhite:"#F8F8FF",salmon:"#FA8072",antiquewhite:"#FAEBD7",linen:"#FAF0E6",lightgoldenrodyellow:"#FAFAD2",oldlace:"#FDF5E6",magenta:"#FF00FF",deeppink:"#FF1493",orangered:"#FF4500",tomato:"#FF6347",hotpink:"#FF69B4",coral:"#FF7F50",darkorange:"#FF8C00",lightsalmon:"#FFA07A",orange:"#FFA500",lightpink:"#FFB6C1",pink:"#FFC0CB",gold:"#FFD700",peachpuff:"#FFDAB9",navajowhite:"#FFDEAD",moccasin:"#FFE4B5",bisque:"#FFE4C4",mistyrose:"#FFE4E1",blanchedalmond:"#FFEBCD",papayawhip:"#FFEFD5",lavenderblush:"#FFF0F5",seashell:"#FFF5EE",cornsilk:"#FFF8DC",lemonchiffon:"#FFFACD",floralwhite:"#FFFAF0",snow:"#FFFAFA",lightyellow:"#FFFFE0",ivory:"#FFFFF0"},vr=new Int8Array(4),en=new Int32Array(vr.buffer,0,1),pr=new Float32Array(vr.buffer,0,1),bs=/^\s*rgba?\s*\(/i,Oe=String.raw(cr||(cr=oa(["[+-]?(?:[0-9]+(?:.[0-9]+)?|.[0-9]+)%?"],["[+-]?(?:[0-9]+(?:\\.[0-9]+)?|\\.[0-9]+)%?"]))),ys=new RegExp(String.raw(hr||(hr=oa(["^s*rgba?(s*(",")s*,s*(",")s*,s*(",")(?:s*,s*(","))?s*)s*$"],["^\\s*rgba?\\(\\s*(",")\\s*,\\s*(",")\\s*,\\s*(",")(?:\\s*,\\s*(","))?\\s*\\)\\s*$"])),Oe,Oe,Oe,Oe),"i"),xs=new RegExp(String.raw(fr||(fr=oa(["^s*rgba?(s*(",")s+(",")s+(",")(?:s*/s*(","))?s*)s*$"],["^\\s*rgba?\\(\\s*(",")\\s+(",")\\s+(",")(?:\\s*/\\s*(","))?\\s*\\)\\s*$"])),Oe,Oe,Oe,Oe),"i");function nn(n,a,t){return Math.min(t,Math.max(a,n))}function aa(n){return n.endsWith("%")?Math.round(nn(parseFloat(n),0,100)/100*255):Math.round(nn(parseFloat(n),0,255))}function _s(n){return n.endsWith("%")?nn(parseFloat(n),0,100)/100:nn(parseFloat(n),0,1)}function Ct(n){var a=0,t=0,e=0,r=1,i=n.toLowerCase();if(i==="transparent")return{r:0,g:0,b:0,a:0};if(i in lt)return Ct(lt[i]);if(n[0]==="#")n.length===4||n.length===5?(a=parseInt(n.charAt(1)+n.charAt(1),16),t=parseInt(n.charAt(2)+n.charAt(2),16),e=parseInt(n.charAt(3)+n.charAt(3),16),n.length===5&&(r=parseInt(n.charAt(4)+n.charAt(4),16)/255)):(a=parseInt(n.charAt(1)+n.charAt(2),16),t=parseInt(n.charAt(3)+n.charAt(4),16),e=parseInt(n.charAt(5)+n.charAt(6),16)),n.length===9&&(r=parseInt(n.charAt(7)+n.charAt(8),16)/255);else if(bs.test(n)){var o=n.match(ys)||n.match(xs);o&&(a=aa(o[1]),t=aa(o[2]),e=aa(o[3]),o[4]&&(r=_s(o[4])))}return{r:a,g:t,b:e,a:r}}function Be(n){var a=arguments.length>1&&arguments[1]!==void 0?arguments[1]:!1,t=Ct(n),e=t.r,r=t.g,i=t.b,o=t.a;return a?[e/255*o,r/255*o,i/255*o,o]:[e/255,r/255,i/255,o]}var ut={};for(wt in lt)ut[wt]=he(lt[wt]),ut[lt[wt]]=ut[wt];var wt;function mr(n,a,t,e,r){return en[0]=e<<24|t<<16|a<<8|n,r&&(en[0]=en[0]&4278190079),pr[0]}function he(n){if(n=n.toLowerCase(),typeof ut[n]<"u")return ut[n];var a=Ct(n),t=a.r,e=a.g,r=a.b,i=a.a;i=i*255|0;var o=mr(t,e,r,i,!0);return ut[n]=o,o}function ke(n,a){pr[0]=he(n);var t=en[0];a&&(t=t|16777216);var e=t&255,r=t>>8&255,i=t>>16&255,o=t>>24&255;return[e,r,i,o]}function Ke(n){var a=n>>>8&255,t=n>>>16&255,e=n>>>24&255,r=n&255;return(r<<24|e<<16|t<<8|a)>>>0}function sn(n,a,t,e){return(t<<24|a<<16|n<<8|e)>>>0}function la(n,a,t,e,r,i){var o=on(n,t,e,r,i),s=Z(o,2),l=s[0],u=s[1],d=new Uint8Array(4);n.bindFramebuffer(n.FRAMEBUFFER,a),n.readPixels(l,u,1,1,n.RGBA,n.UNSIGNED_BYTE,d);var c=Z(d,4),f=c[0],h=c[1],v=c[2],p=c[3];return[f,h,v,p]}function ua(n){var a=Ct(n),t=a.r,e=a.g,r=a.b,i=a.a,o=(t/255).toFixed(6),s=(e/255).toFixed(6),l=(r/255).toFixed(6),u=i.toFixed(6);return"vec4(".concat(o,", ").concat(s,", ").concat(l,", ").concat(u,")")}function xr(n,a){if(typeof n!="object"&&typeof n!="function"||!n)return n;for(var t,e,r=xr.call,i=typeof Symbol<"u"&&(t=n[Symbol.toPrimitive])!=null,o=i?1:2;o--;)if((i||typeof(t=a==="string"==!o?n.valueOf:n.toString)=="function")&&(typeof(e=i?r.call(t,n,a||"default"):r.call(t,n))!="object"&&typeof e!="function"||!e))return e;throw new TypeError(i?"@@toPrimitive must return a primitive value.":"Cannot convert object to primitive value")}function _r(n){var a=xr(n,"string");return typeof a=="symbol"?a:a+""}function S(n,a,t){return(a=_r(a))in n?Object.defineProperty(n,a,{value:t,enumerable:!0,configurable:!0,writable:!0}):n[a]=t,n}function br(n,a){var t=Object.keys(n);if(Object.getOwnPropertySymbols){var e=Object.getOwnPropertySymbols(n);a&&(e=e.filter(function(r){return Object.getOwnPropertyDescriptor(n,r).enumerable})),t.push.apply(t,e)}return t}function O(n){for(var a=1;a<arguments.length;a++){var t=arguments[a]!=null?arguments[a]:{};a%2?br(Object(t),!0).forEach(function(e){S(n,e,t[e])}):Object.getOwnPropertyDescriptors?Object.defineProperties(n,Object.getOwnPropertyDescriptors(t)):br(Object(t)).forEach(function(e){Object.defineProperty(n,e,Object.getOwnPropertyDescriptor(t,e))})}return n}function Ts(n){var a=typeof Symbol<"u"&&n[Symbol.iterator]||n["@@iterator"];if(Array.isArray(n)&&(a==null||a===(typeof Symbol<"u"&&[][Symbol.iterator])||a===[]["@@iterator"]))return n;if(a!=null){for(var t,e=[],r=a.call(n);!(t=r.next()).done;)e.push(t.value);return e}}function Ss(){throw new TypeError(`Invalid attempt to spread non-iterable instance.
In order to be iterable, non-array objects must have a [Symbol.iterator]() method.`)}function V(n){var a=Ts(n);return a===n?tn(n):a||an(n)||Ss()}function q(n,a){if(!(n instanceof a))throw new TypeError("Cannot call a class as a function")}function yr(n,a){for(var t=0;t<a.length;t++){var e=a[t];e.enumerable=e.enumerable||!1,e.configurable=!0,"value"in e&&(e.writable=!0),Object.defineProperty(n,_r(e.key),e)}}function Y(n,a,t){return a&&yr(n.prototype,a),t&&yr(n,t),Object.defineProperty(n,"prototype",{writable:!1}),n}function Ze(n){return Ze=Object.setPrototypeOf?Object.getPrototypeOf.bind():function(a){return a.__proto__||Object.getPrototypeOf(a)},Ze(n)}function Tr(){try{var n=!Boolean.prototype.valueOf.call(Reflect.construct(Boolean,[],function(){}))}catch{}return(Tr=function(){return!!n})()}function Es(n){if(n===void 0)throw new ReferenceError("this hasn't been initialised - super() hasn't been called");return n}function As(n,a){if(a&&(typeof a=="object"||typeof a=="function"))return a;if(a!==void 0)throw new TypeError("Derived constructors may only return object or undefined");return Es(n)}function ne(n,a,t){return a=Ze(a),As(n,Tr()?Reflect.construct(a,t||[],Ze(n).constructor):a.apply(n,t))}function da(n,a){return da=Object.setPrototypeOf?Object.setPrototypeOf.bind():function(t,e){return t.__proto__=e,t},da(n,a)}function ae(n,a){if(typeof a!="function"&&a!==null)throw new TypeError("Super expression must either be null or a function");n.prototype=Object.create(a&&a.prototype,{constructor:{value:n,writable:!0,configurable:!0}}),Object.defineProperty(n,"prototype",{writable:!1}),a&&da(n,a)}function K(n){"@babel/helpers - typeof";return K=typeof Symbol=="function"&&typeof Symbol.iterator=="symbol"?function(a){return typeof a}:function(a){return a&&typeof Symbol=="function"&&a.constructor===Symbol&&a!==Symbol.prototype?"symbol":typeof a},K(n)}function Ae(n){return K(n)==="object"&&n!==null&&"attribute"in n}function Pt(){var n=`
float sdf_circle(vec2 uv, float size) {
  return length(uv) - size;
}
`;return{name:"circle",glsl:n,uniforms:[]}}function ca(n){var a,t=WebGL2RenderingContext,e=t.UNSIGNED_BYTE,r=(a=n?.color)!==null&&a!==void 0?a:{attribute:"color"};if(!Ae(r)){var i=r,o=`
vec4 layer_fill() {
  return `.concat(ua(i),`;
}
`);return{name:"fill",uniforms:[],attributes:[],glsl:o}}var s=r.attribute,l=`
vec4 layer_fill(vec4 v_fillColor) {
  return v_fillColor;
}
`;return{name:"fill",uniforms:[],attributes:[{name:"fillColor",size:4,type:e,normalized:!0,source:s}],glsl:l}}function Sr(n,a){if(typeof n=="string"){var t=Be(n).map(function(u){return u.toFixed(6)}),e=Z(t,4),r=e[0],i=e[1],o=e[2],s=e[3];return{glsl:"vec4(".concat(r,", ").concat(i,", ").concat(o,", ").concat(s,")"),attributes:[],needsNodeColors:!1}}if("node"in n&&n.node)return{glsl:n.node==="source"?"v_sourceColor":"v_targetColor",attributes:[],needsNodeColors:!0};var l=n;return{glsl:"v_".concat(a),attributes:[{name:"a_".concat(a),size:4,type:WebGL2RenderingContext.UNSIGNED_BYTE,normalized:!0,source:l.attribute,defaultValue:l.default}],needsNodeColors:!1}}function Ie(n){var a=n?.color;if(a===void 0){var t=`
// Plain solid color layer
vec4 layer_plain(EdgeContext ctx) {
  return v_color;
}
`;return{name:"plain",glsl:t,uniforms:[],attributes:[]}}var e=Sr(a,"plainColor"),r=`
// Plain solid color layer
vec4 layer_plain(EdgeContext ctx) {
  return `.concat(e.glsl,`;
}
`);return{name:"plain",glsl:r,uniforms:[],attributes:e.attributes,needsNodeColors:e.needsNodeColors}}function ln(){var n=`
// Position at parameter t \u2208 [0, 1]
vec2 path_straight_position(float t, vec2 source, vec2 target) {
  return mix(source, target, t);
}

// Total length of the path (analytical - more efficient than sampling)
float path_straight_length(vec2 source, vec2 target) {
  return length(target - source);
}
`;return{name:"straight",segments:1,minBodyLengthRatio:0,linearParameterization:!0,glsl:n,uniforms:[],attributes:[]}}function un(n){var a=n??{},t=a.segments,e=t===void 0?32:t,r=`
const float LOOP_PI = 3.141592653589793;

float loopWorldRadius() {
  float nodeWorldRadius = v_sourceNodeSize * u_correctionRatio / u_sizeRatio;
  return max(v_loopRadius * nodeWorldRadius, 0.001);
}

// Cubic B\xE9zier with P0 = P3 = source.
// Control points extend outward orthogonal to the node surface at exit/entry angles.
vec2 path_loop_position(float t, vec2 source, vec2 target) {
  float R = loopWorldRadius();
  float angle = v_loopAngle + (v_loopFixedOrientation > 0.5 ? u_cameraAngle : 0.0);
  float halfSpread = v_loopSpread * 0.5;

  float exitAngle = angle - halfSpread;
  float entryAngle = angle + halfSpread;

  // Control point distance: at t=0.5 the B\xE9zier reaches 0.75 * cpDist * cos(halfSpread)
  // from source. Solve for cpDist so the loop tip reaches exactly R.
  float cpDist = R / (0.75 * cos(halfSpread));

  vec2 cp1 = source + cpDist * vec2(cos(exitAngle), sin(exitAngle));
  vec2 cp2 = source + cpDist * vec2(cos(entryAngle), sin(entryAngle));

  float u = 1.0 - t;
  vec2 d1 = cp1 - source;
  vec2 d2 = cp2 - source;
  return source + 3.0 * t * u * (u * d1 + t * d2);
}

// Approximate arc length via chord sampling
float path_loop_length(vec2 source, vec2 target) {
  float len = 0.0;
  vec2 prev = path_loop_position(0.0, source, target);
  const int STEPS = 16;
  for (int i = 1; i <= STEPS; i++) {
    float t = float(i) / float(STEPS);
    vec2 cur = path_loop_position(t, source, target);
    len += length(cur - prev);
    prev = cur;
  }
  return len;
}
`;return{name:"loop",segments:e,glsl:r,needsNodeSize:!0,uniforms:[],attributes:[{name:"loopRadius",size:1,type:WebGL2RenderingContext.FLOAT},{name:"loopAngle",size:1,type:WebGL2RenderingContext.FLOAT},{name:"loopSpread",size:1,type:WebGL2RenderingContext.FLOAT},{name:"loopFixedOrientation",size:1,type:WebGL2RenderingContext.FLOAT}],variables:{loopRadius:{type:"number",default:4},loopAngle:{type:"number",default:Math.PI/4},loopSpread:{type:"number",default:80*Math.PI/180},loopFixedOrientation:{type:"number",default:0}},spread:{variable:"loopRadius",compute:function(o){return o+4}}}}var Wr=Ce(Qe());function Ir(n){return K(n)==="object"&&"glsl"in n&&!("attributes"in n)}function Nr(n){return K(n)==="object"&&"glsl"in n&&!("attributes"in n)}var Ft={shapes:[Pt()],variables:{},layers:[ca()],label:{},backdrop:{},labelAttachments:{}},ct={paths:[ln(),un()],extremities:[],variables:{},layers:[Ie()],defaultHead:"none",defaultTail:"none",label:{}},hn=["nodes","topNodes"],fn=["edges","topEdges"],gn=[].concat(fn,hn),zr={nodes:Ft,edges:ct,depthLayers:V(gn)};var Fs=function(a){return a},ks=function(a){return a*a},Is=function(a){return a*(2-a)},Ns=function(a){return(a*=2)<1?.5*a*a:-.5*(--a*(a-2)-1)},zs=function(a){return a*a*a},Gs=function(a){return--a*a*a+1},Ms=function(a){return(a*=2)<1?.5*a*a*a:.5*((a-=2)*a*a+2)},Os=function(a){return a===0?0:Math.pow(2,10*(a-1))},Bs=function(a){return a===1?1:1-Math.pow(2,-10*a)},Ws=function(a){return a===0?0:a===1?1:a<.5?Math.pow(2,10*(2*a-1))/2:(2-Math.pow(2,-10*(2*a-1)))/2},fa={linear:Fs,quadraticIn:ks,quadraticOut:Is,quadraticInOut:Ns,cubicIn:zs,cubicOut:Gs,cubicInOut:Ms,exponentialIn:Os,exponentialOut:Bs,exponentialInOut:Ws};function vn(n){return n?typeof n=="function"?n:fa[n]:fa.linear}function pa(n){return K(n)==="object"&&n!==null&&"attribute"in n}function Ur(n){return typeof n=="function"}function Hr(n){return K(n)==="object"&&n!==null&&"when"in n&&typeof n.when=="function"&&"then"in n}function $r(n){return K(n)==="object"&&n!==null&&"whenState"in n&&"then"in n}function Vr(n){return K(n)==="object"&&n!==null&&"whenData"in n&&"then"in n}var Us={isHovered:!1,isLabelHovered:!1,isHidden:!1,isHighlighted:!1,isDragged:!1},Hs={isHovered:!1,isLabelHovered:!1,isHidden:!1,isHighlighted:!1,parallelIndex:0,parallelCount:1},$s={isIdle:!0,isPanning:!1,isZooming:!1,isDragging:!1,hasHovered:!1,hasHighlighted:!1};function ma(n){return O(O({},Us),n)}function ba(n){return O(O({},Hs),n)}function ya(n){return O(O({},$s),n)}var Vs={x:{attribute:"x"},y:{attribute:"y"},size:{whenState:"isHovered",then:{attribute:"size",defaultValue:12},else:{attribute:"size",defaultValue:10}},color:{attribute:"color",defaultValue:"#666"},label:{attribute:"label"},visibility:{whenState:"isHidden",then:"hidden",else:"visible"},labelVisibility:{whenState:"isHovered",then:"visible",else:"auto"},backdropVisibility:{whenState:"isHovered",then:"visible",else:"hidden"},backdropColor:"#ffffff",backdropShadowColor:"rgba(0, 0, 0, 0.5)",backdropShadowBlur:12,backdropPadding:6},js={size:{attribute:"size",defaultValue:1},color:{attribute:"color",defaultValue:"#ccc"},label:{attribute:"label"},visibility:{whenState:"isHidden",then:"hidden",else:"visible"}};var xa={nodes:O(O({},Vs),{},{depth:{whenState:"isHovered",then:"topNodes",else:"nodes"}}),edges:O(O({},js),{},{depth:{whenState:["isHighlighted","isHovered"],then:"topEdges",else:"edges"}})};function jr(n){return"min"in n||"max"in n||"minValue"in n||"maxValue"in n||"easing"in n}function Xr(n){return"dict"in n}function _a(n){if(typeof n=="string")return function(t){return t[n]===!0};if(Array.isArray(n))return function(t){return n.every(function(e){return t[e]===!0})};if(K(n)==="object"&&n!==null){var a=Object.entries(n);return function(t){return a.every(function(e){var r=Z(e,2),i=r[0],o=r[1];return t[i]===o})}}return function(){return!1}}function qr(n){if(typeof n=="string")return function(t){return!!t[n]};if(Array.isArray(n))return function(t){return n.every(function(e){return!!t[e]})};if(K(n)==="object"&&n!==null){var a=Object.entries(n);return function(t){return a.every(function(e){var r=Z(e,2),i=r[0],o=r[1];return t[i]===o})}}return function(){return!1}}function Yr(n,a){return _a(n)(a)}function Xs(n){var a,t,e=n.attribute,r=n.defaultValue,i=n.minValue,o=n.maxValue,s=n.min!==void 0||n.max!==void 0,l=vn(n.easing),u=n.min,d=(a=n.min)!==null&&a!==void 0?a:0,c=(t=n.max)!==null&&t!==void 0?t:1;return function(f,h,v,p,m){var g=f[e];if(g===void 0)return r??m;var b=Number(g);if(isNaN(b))return r??m;if(!s)return b;var y=i??b,_=o??b;if(_===y)return u??b;var x=Math.max(0,Math.min(1,(b-y)/(_-y)));return d+l(x)*(c-d)}}function qs(n){if(Xr(n)){var a=n.attribute,t=n.dict,e=n.defaultValue;return function(s,l,u,d,c){var f,h=s[a];if(h===void 0)return e??c;var v=String(h);return(f=v in t?t[v]:e)!==null&&f!==void 0?f:c}}if(jr(n))return Xs(n);var r=n,i=r.attribute,o=r.defaultValue;return function(s,l,u,d,c){var f,h=s[i];return(f=h===void 0?o:h)!==null&&f!==void 0?f:c}}function Je(n){if(n==null)return function(c,f,h,v,p){return p};if(K(n)!=="object"&&typeof n!="function")return function(){return n};if(Hr(n)){var a=n.when,t=Je(n.then),e=Je(n.else);return function(c,f,h,v,p){return(a(c,f,h,v)?t:e)(c,f,h,v,p)}}if($r(n)){var r=_a(n.whenState),i=Je(n.then),o=Je(n.else);return function(c,f,h,v,p){return(r(f)?i:o)(c,f,h,v,p)}}if(Vr(n)){var s=qr(n.whenData),l=Je(n.then),u=Je(n.else);return function(c,f,h,v,p){return(s(c)?l:u)(c,f,h,v,p)}}if(Ur(n)){var d=n;return function(c,f,h,v,p){var m;return(m=d(c,f,h,v))!==null&&m!==void 0?m:p}}return pa(n)?qs(n):function(){return n}}function _e(n){if(n==null)return"static";if(Hr(n))return"graph-state";if($r(n)){var a=_e(n.then),t=n.else!==void 0?_e(n.else):"static";return pe("item-state",pe(a,t))}if(Vr(n)){var e=_e(n.then),r=n.else!==void 0?_e(n.else):"static";return pe(e,r)}return Ur(n)?"graph-state":(pa(n),"static")}function pe(n,a){return n==="graph-state"||a==="graph-state"?"graph-state":n==="item-state"||a==="item-state"?"item-state":"static"}function bn(n){var a=n?Array.isArray(n)?n:[n]:[],t="static",e=null,r=null,i=!0,o=function(Ee){return!!Ee&&K(Ee)==="object"&&("x"in Ee||"y"in Ee)},s=M(a),l;try{for(s.s();!(l=s.n()).done;){var u=l.value;if("cases"in u&&Object.values(u.cases).some(o)&&(i=!1),"then"in u&&(o(u.then)||o(u.else))&&(i=!1),"matchData"in u&&"cases"in u)for(var d=u.cases,c=0,f=Object.values(d);c<f.length;c++)for(var h=f[c],v=0,p=Object.values(h);v<p.length;v++){var m=p[v];t=pe(t,_e(m))}else if("matchState"in u&&"cases"in u){t=pe(t,"item-state");for(var g=u.cases,b=0,y=Object.values(g);b<y.length;b++)for(var _=y[b],x=0,T=Object.values(_);x<T.length;x++){var R=T[x];t=pe(t,_e(R))}}else if("when"in u&&"then"in u)t="graph-state";else if("whenState"in u){t=pe(t,"item-state");var E=u.then;if(E&&K(E)==="object")for(var C=0,D=Object.values(E);C<D.length;C++){var P=D[C];t=pe(t,_e(P))}var w=u.else;if(w&&K(w)==="object")for(var F=0,A=Object.values(w);F<A.length;F++){var L=A[F];t=pe(t,_e(L))}}else if("whenData"in u){var I=u.then;if(I&&K(I)==="object")for(var k=0,N=Object.values(I);k<N.length;k++){var z=N[k];t=pe(t,_e(z))}var G=u.else;if(G&&K(G)==="object")for(var U=0,H=Object.values(G);U<H.length;U++){var Q=H[U];t=pe(t,_e(Q))}}else for(var $=0,X=Object.entries(u);$<X.length;$++){var se=Z(X[$],2),re=se[0],de=se[1];if(!Ta.has(re))if(t=pe(t,_e(de)),(re==="x"||re==="y")&&pa(de)){var Se=de.attribute,Ge=re==="x"?e:r;(jr(de)||Xr(de)||Ge&&Ge!==Se)&&(i=!1),re==="x"&&!e&&(e=Se),re==="y"&&!r&&(r=Se)}else(re==="x"||re==="y")&&(i=!1)}}}catch(Me){s.e(Me)}finally{s.f()}return{dependency:t,xAttribute:e,yAttribute:r,positionsFromAttributes:i&&!!e&&!!r}}var Re={size:10,color:"#666",opacity:1,shape:"circle",rotationAlignment:"viewport",labelRotationAlignment:"viewport",visibility:"visible",depth:"nodes",zIndex:0,label:"",labelColor:"#000",labelSize:12,labelFont:"sans-serif",labelVisibility:"auto",labelPosition:"right",labelAngle:0,labelDepth:"nodes",backdropVisibility:"hidden",backdropColor:"transparent",backdropShadowColor:"transparent",backdropShadowBlur:0,backdropPadding:0,backdropBorderColor:"transparent",backdropBorderWidth:0,backdropCornerRadius:0,backdropLabelPadding:-1,backdropArea:"both",labelAttachment:null,labelAttachmentPlacement:"below"},yn=12,pn={size:1,color:"#ccc",opacity:1,path:"straight",selfLoopPath:"loop",parallelSpread:.25,tail:"none",head:"none",visibility:"visible",depth:"edges",zIndex:0,label:"",labelColor:"#666",labelSize:yn,labelVisibility:"auto",labelDepth:"edges"},Ta=new Set(["when","whenState","whenData","then","else"]),Gr=Object.keys(Re),Ys=Object.values(Re),Mr=Object.keys(pn),Ks=Object.values(pn),Or=Symbol("not constant");function mn(n,a){var t=[],e=[],r=[];for(var i in n)if(!Ta.has(i)){var o=n[i];t.push(i),e.push(Je(o));var s=o!=null&&K(o)!=="object"&&typeof o!="function";r.push(s?o:Or)}var l="depth"in n&&!("labelDepth"in n),u=t.length;return function(d,c,f,h,v){for(var p=0;p<u;p++){var m,g=t[p],b=r[p];d[g]=b!==Or?b:e[p](c,f,h,v,(m=d[g])!==null&&m!==void 0?m:a[g])}l&&(d.labelDepth=d.depth)}}function Br(n,a){var t=new Map;for(var e in n)t.set(e,mn(n[e],a));return t}function ga(n,a,t){var e=mn(n.then,a),r=n.else?mn(n.else,a):null;return function(i,o,s,l,u){t(o,s,l,u)?e(i,o,s,l,u):r?.(i,o,s,l,u)}}function Zs(n,a){if("matchData"in n&&"cases"in n){var t=n.matchData,e=Br(n.cases,a);return function(u,d,c,f,h){var v,p;return(v=e.get(String((p=d[t])!==null&&p!==void 0?p:"")))===null||v===void 0?void 0:v(u,d,c,f,h)}}if("matchState"in n&&"cases"in n){var r=n.matchState,i=Br(n.cases,a);return function(u,d,c,f,h){var v,p;return(v=i.get(String((p=c[r])!==null&&p!==void 0?p:"")))===null||v===void 0?void 0:v(u,d,c,f,h)}}if("when"in n&&"then"in n){var o=n.when;return ga(n,a,o)}if("whenState"in n&&"then"in n){var s=_a(n.whenState);return ga(n,a,function(u,d){return s(d)})}if("whenData"in n&&"then"in n){var l=qr(n.whenData);return ga(n,a,function(u){return l(u)})}return mn(n,a)}function Kr(n,a){var t=(Array.isArray(n)?n:[n]).map(function(r){return Zs(r,a)}),e=t.length;return function(r,i,o,s,l){for(var u=0;u<e;u++)t[u](r,i,o,s,l)}}function Zr(n){var a=n?Kr(n,Re):null;return function(t,e,r,i,o){var s;if(o){s=o;for(var l=0,u=Gr.length;l<u;l++)s[Gr[l]]=Ys[l]}else s=O({},Re);if(s.x=void 0,s.y=void 0,s.labelBackgroundColor=void 0,s.labelBackgroundPadding=void 0,s.labelCursor=void 0,!a){var d,c,f,h,v;return s.x=(d=t.x)!==null&&d!==void 0?d:0,s.y=(c=t.y)!==null&&c!==void 0?c:0,s.size=(f=t.size)!==null&&f!==void 0?f:10,s.color=(h=t.color)!==null&&h!==void 0?h:"#666",s.label=(v=t.label)!==null&&v!==void 0?v:"",s}return a(s,t,e,r,i),s}}function Qr(n){var a=n?Kr(n,pn):null;return function(t,e,r,i,o){var s;if(o){s=o;for(var l=0,u=Mr.length;l<u;l++)s[Mr[l]]=Ks[l]}else s=O({},pn);if(!a){var d,c,f;return s.size=(d=t.size)!==null&&d!==void 0?d:1,s.color=(c=t.color)!==null&&c!==void 0?c:"#ccc",s.label=(f=t.label)!==null&&f!==void 0?f:"",s}return a(s,t,e,r,i),typeof s.labelPosition=="number"&&(s.labelPosition=void 0),s}}function Qs(n,a,t){var e,r;if(n==null)return t;if(typeof n=="function")return(e=n(a))!==null&&e!==void 0?e:t;if(K(n)==="object"&&"when"in n){var i,o=n,s=o.when(a),l=s?o.then:o.else;return l===void 0?t:typeof l=="function"?(i=l(a))!==null&&i!==void 0?i:t:l??t}if(K(n)==="object"&&"whenState"in n){var u,d=n,c=Yr(d.whenState,a),f=c?d.then:d.else;return f===void 0?t:typeof f=="function"?(u=f(a))!==null&&u!==void 0?u:t:f??t}return(r=n)!==null&&r!==void 0?r:t}function Jr(n,a){var t={};if(!n)return t;var e=Array.isArray(n)?n:[n],r=M(e),i;try{for(r.s();!(i=r.n()).done;){var o=i.value;if("when"in o){var s=o.when(a)?o.then:o.else;s&&va(t,s,a)}else if("whenState"in o){var l=Yr(o.whenState,a)?o.then:o.else;l&&va(t,l,a)}else va(t,o,a)}}catch(u){r.e(u)}finally{r.f()}return t}function va(n,a,t){for(var e=0,r=Object.entries(a);e<r.length;e++){var i=Z(r[e],2),o=i[0],s=i[1];Ta.has(o)||(n[o]=Qs(s,t))}}var xn=(function(n){function a(){var t;return q(this,a),t=ne(this,a),t.rawEmitter=t,t}return ae(a,n),Y(a)})(Wr.EventEmitter);var ei=zr;function Sa(n,a){var t=a.size;if(t!==0){var e=n.length;n.length+=t;var r=0;a.forEach(function(i){n[e+r]=i,r++})}}function ti(n){n=n||{};for(var a=0,t=arguments.length<=1?0:arguments.length-1;a<t;a++){var e=a+1<1||arguments.length<=a+1?void 0:arguments[a+1];e&&Object.assign(n,e)}return n}function ht(n,a){for(var t in a)if(Object.prototype.hasOwnProperty.call(a,t)&&a[t]!==n[t])return!0;return!1}function ni(n,a){var t=n,e=a;for(var r in t)if(Object.prototype.hasOwnProperty.call(t,r)&&t[r]!==e[r])return!1;for(var i in e)if(Object.prototype.hasOwnProperty.call(e,i)&&e[i]!==t[i])return!1;return!0}function et(n,a,t){t?n.add(a):n.size>0&&n.delete(a)}var ri=Ce(_n());var ii={easing:"quadraticInOut",duration:150};function We(n){return n.labelVisibility==="visible"&&n.visibility!=="hidden"}function Ea(n){return n.backdropVisibility==="visible"&&n.visibility!=="hidden"}function Tn(n){return[n.rotationAlignment==="graph"?1:0,n.labelRotationAlignment==="graph"?1:0]}function Aa(n,a,t){var e=n[a];if(e)for(var r=0;r<e.length;r++){var i=e[r];if(!(t<i.offset||t>=i.offset+i.count)){if(i.count===1)e.splice(r,1);else if(t===i.offset)i.offset++,i.count--;else if(t===i.offset+i.count-1)i.count--;else{var o=t+1,s=i.offset+i.count-o;i.count=t-i.offset,e.splice(r+1,0,{offset:o,count:s})}return}}}function Ra(n,a,t){if(!n[a]){n[a]=[{offset:t,count:1}];return}for(var e=n[a],r=e.length,i=0;i<e.length;i++)if(t<e[i].offset){r=i;break}var o=r>0?e[r-1]:null,s=r<e.length?e[r]:null,l=o&&o.offset+o.count===t,u=s&&t+1===s.offset;l&&u?(o.count+=1+s.count,e.splice(r,1)):l?o.count++:u?(s.offset--,s.count++):e.splice(r,0,{offset:t,count:1})}function oi(n){if(!(0,ri.default)(n))throw new Error("Sigma: invalid graph instance.")}function Sn(n){var a=Z(n.x,2),t=a[0],e=a[1],r=Z(n.y,2),i=r[0],o=r[1],s=Math.max(e-t,o-i),l=(e+t)/2,u=(o+i)/2;(s===0||Math.abs(s)===1/0||isNaN(s))&&(s=1),isNaN(l)&&(l=0),isNaN(u)&&(u=0);var d=function(f){return{x:.5+(f.x-l)/s,y:.5+(f.y-u)/s}};return d.applyTo=function(c){c.x=.5+(c.x-l)/s,c.y=.5+(c.y-u)/s},d.inverse=function(c){return{x:l+s*(c.x-.5),y:u+s*(c.y-.5)}},d.ratio=s,d}var En={hideEdgesOnMove:!1,hideLabelsOnMove:!1,renderLabels:!0,renderEdgeLabels:!1,edgeLabelAnchors:"nodeLabels",enableEdgeEvents:!1,nodeLabelEvents:!1,edgeLabelEvents:!1,pickingDownSizingRatio:2,nodePickingPadding:0,edgePickingPadding:4,labelPickingPadding:10,stagePadding:30,minEdgeThickness:1.7,minNodeSize:0,antiAliasingFeather:1,antialiasEdges:!0,antialiasNodes:!0,dragTimeout:100,draggedEventsTolerance:3,inertiaDuration:200,inertiaRatio:3,zoomDuration:250,zoomingRatio:1.7,doubleClickTimeout:300,doubleClickZoomingRatio:2.2,doubleClickZoomingDuration:200,tapMoveTolerance:10,zoomToSizeRatioFunction:Math.sqrt,itemSizesReference:"positions",autoRescale:!0,autoRescaleContent:"positions",enableNodeDrag:!1,getDraggedNodes:function(a){return[a]},getNodeDragPosition:null,setNodeDragPosition:null,dragPositionToAttributes:null,labelDensity:1,labelGridCellSize:100,labelRenderedSizeThreshold:6,labelPixelSnapping:!0,minCameraRatio:null,maxCameraRatio:null,enableCameraZooming:!0,enableCameraPanning:!0,enableCameraRotation:!0,enableCameraMouseRotation:!0,cameraPanBoundaries:null,gestureTarget:"graph",sharedGestureWheelMessage:"Use Ctrl + scroll to zoom the graph",sharedGestureAppleWheelMessage:"Use \u2318 + scroll to zoom the graph",sharedGestureTouchMessage:"Use two fingers to move the graph",allowInvalidContainer:!1,DEBUG_displayPickingLayer:!1,DEBUG_logShaders:!1,DEBUG_logRenderStats:!1,DEBUG_gpuTimerQueries:!1};function An(n){if(typeof n.labelDensity!="number"||n.labelDensity<0)throw new Error("Settings: invalid `labelDensity`. Expecting a positive number.");var a=n.minCameraRatio,t=n.maxCameraRatio;if(typeof a=="number"&&typeof t=="number"&&t<a)throw new Error("Settings: invalid camera ratio boundaries. Expecting `maxCameraRatio` to be greater than `minCameraRatio`.");if(n.setNodeDragPosition&&n.dragPositionToAttributes)throw new Error("Settings: `setNodeDragPosition` and `dragPositionToAttributes` cannot be used together. Apply the transform inside `setNodeDragPosition` instead.")}function si(n){return ti({},En,n)}var Js=new Set(["italic","oblique"]),el=new Set(["bold","bolder","lighter"]);function Rn(n){for(var a="normal",t="normal",e=n.trim(),r=e.split(/\s+/),i=0,o=0;o<r.length;o++){var s=r[o].toLowerCase();if(Js.has(s))t=s,i=o+1;else if(el.has(s)||/^\d{3}$/.test(s))a=s,i=o+1;else if(s==="normal")i=o+1;else break}var l=r.slice(i).join(" ");return{family:l||e,weight:a,style:t}}function ft(n,a,t){var e=document.createElement(n);if(a)for(var r in a)e.style[r]=a[r];if(t)for(var i in t)e.setAttribute(i,t[i]);return e}function kt(){return typeof window.devicePixelRatio<"u"?window.devicePixelRatio:1}var gi=Ce(Qe());function tl(n){var a=n.type===WebGL2RenderingContext.FLOAT&&!n.normalized,t=n.type===WebGL2RenderingContext.UNSIGNED_BYTE&&n.size===4&&n.normalized;if(!a&&!t)throw new Error('Attribute "'.concat(n.name,'" is invalid: only non-normalized FLOAT and normalized UNSIGNED_BYTE with size 4 are supported.'));return n.normalized?1:n.size}function Fn(n){var a=0;return n.forEach(function(t){return a+=tl(t)}),a}function vi(n,a,t){var e=n==="VERTEX"?a.VERTEX_SHADER:a.FRAGMENT_SHADER,r=a.createShader(e);if(r===null)throw new Error("loadShader: error while creating the shader");a.shaderSource(r,t),a.compileShader(r);var i=a.getShaderParameter(r,a.COMPILE_STATUS);if(!i){var o=a.getShaderInfoLog(r);throw a.deleteShader(r),new Error(`loadShader: error while compiling the shader:
`.concat(o,`
`).concat(t))}return r}function In(n,a){return vi("VERTEX",n,a)}function Nn(n,a){return vi("FRAGMENT",n,a)}function zn(n,a){var t=n.createProgram();if(t===null)throw new Error("loadProgram: error while creating the program.");var e,r;for(e=0,r=a.length;e<r;e++)n.attachShader(t,a[e]);n.linkProgram(t);var i=n.getProgramParameter(t,n.LINK_STATUS);if(!i){var o=n.getProgramInfoLog(t);throw n.deleteProgram(t),new Error("loadProgram: error while linking the program: ".concat(o))}return t}function Da(n){var a=n.gl,t=n.buffer,e=n.program,r=n.vertexShader,i=n.fragmentShader;a.deleteShader(r),a.deleteShader(i),a.deleteProgram(e),a.deleteBuffer(t)}function J(n){return n%1===0?n.toFixed(1):n.toString()}var kn=new Map,pi=new Map,nl=0;function Pa(n,a){var t,e=(t=n.variables)===null||t===void 0||(t=t[a.source||a.name.replace(/^a_/,"")])===null||t===void 0?void 0:t.default,r=typeof e=="number"?e:typeof a.defaultValue=="number"?a.defaultValue:0;return J(r)}function Mt(n,a,t){var e,r=arguments.length>3&&arguments[3]!==void 0?arguments[3]:function(o){return"v_".concat(o.name.replace(/^a_/,""))},i=[a,t].concat(V(n.uniforms.filter(function(o){return o.type==="float"}).map(function(o){var s;return J((s=o.value)!==null&&s!==void 0?s:0)})),V(((e=n.attributes)!==null&&e!==void 0?e:[]).map(r)));return"sdf_".concat(n.name,"(").concat(i.join(", "),")")}function al(n){var a,t=n.name,e=n.uniforms.filter(function(o){return o.type==="float"&&o.value!==void 0&&o.value!==0}).map(function(o){return"".concat(o.name.replace("u_",""),"=").concat(o.value)}).sort(),r=((a=n.attributes)!==null&&a!==void 0?a:[]).map(function(o){var s;return"".concat(o.name,"@").concat((s=o.source)!==null&&s!==void 0?s:"","=").concat(Pa(n,o))}),i=[].concat(V(e),V(r));return i.length>0&&(t+="#"+i.join("#")),t}function mi(n){var a=al(n);if(!kn.has(a)){var t={},e=M(n.uniforms),r;try{for(e.s();!(r=e.n()).done;){var i=r.value;i.type==="float"&&i.value!==void 0&&(t[i.name]=i.value)}}catch(o){e.e(o)}finally{e.f()}kn.set(a,{shape:n,uniformValues:t,slug:a}),pi.set(a,nl++)}return a}function vt(n){var a;return(a=pi.get(n))!==null&&a!==void 0?a:-1}function bi(n){var a=[],t=new Set,e=new Set,r=/mat2 rotate2D\(float angle\)\s*\{[^}]+\}/,i=M(n),o;try{for(i.s();!(o=i.n()).done;){var s=o.value;if(!e.has(s.name)){e.add(s.name);var l=s.glsl;r.test(l)&&(t.has("rotate2D")?l=l.replace(r,""):t.add("rotate2D")),a.push(l)}}}catch(u){i.e(u)}finally{i.f()}return a.join(`
`)}function yi(){return bi(Array.from(kn.values()).map(function(n){return n.shape}))}function xi(n){var a=Array.from(kn.entries());if(a.length===0)return`
float querySDF(int shapeId, vec2 uv, float size) {
  return length(uv) - size;
}
`;var t=a.map(function(e,r){var i=Z(e,2),o=i[0],s=i[1].shape,l=Mt(s,"uv","size",function(u){var d=u.name.replace(/^a_/,"");return n!=null&&n.has(d)?"g_".concat(d):Pa(s,u)});return"    case ".concat(r,": return ").concat(l,"; // ").concat(o)}).join(`
`);return`
float querySDF(int shapeId, vec2 uv, float size) {
  switch (shapeId) {
`.concat(t,`
    default: return length(uv) - size;
  }
}
`)}function Gn(n){return bi(n)}function pt(n){return V(new Map(n.flatMap(function(a){return a.uniforms}).map(function(a){return[a.name,a]})).values())}function _i(n,a){if(n.length===0)return`
void queryNodeSDF(int shapeId, vec2 uv, float size) {
  context.sdf = length(uv) - size;
  context.inradiusFactor = 1.0;
}
`;var t=function(c){return Mt(c,"uv","size")},e=function(c){var f,h;return(f=c.inradiusFactorGLSL)!==null&&f!==void 0?f:J((h=c.inradiusFactor)!==null&&h!==void 0?h:1)};if(n.length===1){var r=n[0];return`
void queryNodeSDF(int shapeId, vec2 uv, float size) {
  context.sdf = `.concat(t(r),`;
  context.inradiusFactor = `).concat(e(r),`;
}
`)}var i=n.map(function(d,c){return"    case ".concat(c,": // ").concat(d.name,`
      context.sdf = `).concat(t(d),`;
      context.inradiusFactor = `).concat(e(d),`;
      break;`)}).join(`
`),o=n[0],s="",l="shapeId";if(a&&a.length>1){var u=a.map(function(d,c){return"    case ".concat(d,": return ").concat(c,"; // ").concat(n[c].name)}).join(`
`);s=`
int globalToLocalShapeId(int globalId) {
  switch (globalId) {
`.concat(u,`
    default: return 0;
  }
}
`),l="globalToLocalShapeId(shapeId)"}return"".concat(s,`
void queryNodeSDF(int shapeId, vec2 uv, float size) {
  switch (`).concat(l,`) {
`).concat(i,`
    default:
      context.sdf = `).concat(t(o),`;
      context.inradiusFactor = `).concat(e(o),`;
  }
}
`)}var nt={right:0,left:1,above:2,below:3,over:4},at=5,Mn=3,Fa=`
float matrixScaleX = length(vec2(u_matrix[0][0], u_matrix[1][0]));
float nodeRadiusGraphSpace = nodeSize * u_correctionRatio / u_sizeRatio * 2.0;
float nodeRadiusNDC = nodeRadiusGraphSpace * matrixScaleX;
float nodeRadiusPixels = nodeRadiusNDC * u_resolution.x / 2.0;
`,Ti=`
mat2 rotate2D(float angle) {
  float c = cos(angle);
  float s = sin(angle);
  return mat2(c, -s, s, c);
}
`,ka=`
vec2 getLabelDirection(float positionMode) {
  if (positionMode < 0.5) return vec2(1.0, 0.0);   // Right
  if (positionMode < 1.5) return vec2(-1.0, 0.0);  // Left
  if (positionMode < 2.5) return vec2(0.0, -1.0);  // Above
  if (positionMode < 3.5) return vec2(0.0, 1.0);   // Below
  return vec2(0.0);                                 // Over (centered)
}
`,Si=`
float sdfBox(vec2 p, vec2 halfSize) {
  vec2 d = abs(p) - halfSize;
  return length(max(d, 0.0)) + min(max(d.x, d.y), 0.0);
}
`,Ei=`
float sdfRotatedBox(vec2 p, vec2 halfSize, float angle) {
  float c = cos(-angle);
  float s = sin(-angle);
  vec2 rotatedP = mat2(c, -s, s, c) * p;
  return sdfBox(rotatedP, halfSize);
}
`,Ai=`
float sdfRoundedBox(vec2 p, vec2 halfSize, float radius) {
  vec2 d = abs(p) - halfSize + radius;
  return length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - radius;
}
`,Ri=`
float sdfRoundedRotatedBox(vec2 p, vec2 halfSize, float angle, float radius) {
  float c = cos(-angle);
  float s = sin(-angle);
  vec2 rotatedP = mat2(c, -s, s, c) * p;
  return sdfRoundedBox(rotatedP, halfSize, radius);
}
`,Ia=`
vec2 labelBoxCenter(float positionMode, float labelStart, vec2 halfSize, float textHalfY) {
  if (positionMode < 0.5) return vec2(labelStart + halfSize.x, 0.0);    // right
  if (positionMode < 1.5) return vec2(-(labelStart + halfSize.x), 0.0); // left
  if (positionMode < 2.5) return vec2(0.0, -(labelStart + textHalfY));  // above
  if (positionMode < 3.5) return vec2(0.0, labelStart + textHalfY);     // below
  return vec2(0.0);                                                     // over
}
`,On=2,we=`
uniform float u_minNodeSize;
vec4 readNodeData(sampler2D nodeDataTexture, int nodeDataTextureWidth, int nodeIndex) {
  int t = nodeIndex * `.concat(On,`;
  ivec2 coord = ivec2(t % nodeDataTextureWidth, t / nodeDataTextureWidth);
  vec4 data = texelFetch(nodeDataTexture, coord, 0);
  data.z = max(data.z, u_minNodeSize);
  return data;
}
`),$e=`
vec4 readNodeFlags(sampler2D nodeDataTexture, int nodeDataTextureWidth, int nodeIndex) {
  int t = nodeIndex * `.concat(On,` + 1;
  ivec2 coord = ivec2(t % nodeDataTextureWidth, t / nodeDataTextureWidth);
  return texelFetch(nodeDataTexture, coord, 0);
}
`),Di=`
vec4 readNodeColor(sampler2D nodeDataTexture, int nodeDataTextureWidth, int nodeIndex) {
  int t = nodeIndex * `.concat(On,` + 1;
  ivec2 coord = ivec2(t % nodeDataTextureWidth, t / nodeDataTextureWidth);
  vec4 texel = texelFetch(nodeDataTexture, coord, 0);
  float r = floor(texel.b / 65536.0);
  float g = floor(mod(texel.b, 65536.0) / 256.0);
  float b = mod(texel.b, 256.0);
  return vec4(r / 255.0, g / 255.0, b / 255.0, texel.a);
}
`),rt=`
vec4 readFrameTexel(sampler2D frameTexture, int frameTextureWidth, int index) {
  ivec2 coord = ivec2(index % frameTextureWidth, index / frameTextureWidth);
  return texelFetch(frameTexture, coord, 0);
}
`;function wi(n,a){var t=function(o){return Mt(o,"uv","size")};if(n.length===1)return{code:li(t(n[0])),multiShape:!1};var e=n.map(function(i,o){return"    case ".concat(a?a[o]:o,": return ").concat(t(i),";")}).join(`
`),r=`
float queryShapeSDF(int shapeId, vec2 uv, float size) {
  switch (shapeId) {
`.concat(e,`
    default: return `).concat(t(n[0]),`;
  }
}
int g_shapeId;
`).concat(li("queryShapeSDF(g_shapeId, uv, size)"),`
`);return{code:r,multiShape:!0}}function li(n){return`
float findEdgeDistance(vec2 direction, float size) {
  float lo = 0.0, hi = 2.0;
  for (int i = 0; i < 8; i++) {
    float mid = (lo + hi) * 0.5;
    vec2 uv = direction * mid;
    if (`.concat(n,` < 0.0) lo = mid; else hi = mid;
  }
  return (lo + hi) * 0.5;
}
`)}function rl(n,a){for(;!{}.hasOwnProperty.call(n,a)&&(n=Ze(n))!==null;);return n}function wa(){return wa=typeof Reflect<"u"&&Reflect.get?Reflect.get.bind():function(n,a,t){var e=rl(n,a);if(e){var r=Object.getOwnPropertyDescriptor(e,a);return r.get?r.get.call(arguments.length<3?n:t):r.value}},wa.apply(null,arguments)}function ie(n,a,t,e){var r=wa(Ze(1&e?n.prototype:n),a,t);return 2&e&&typeof r=="function"?function(i){return r.apply(t,i)}:r}var il=1024,ol=1.5,Li=-1,Ot=(function(){function n(a,t){var e=arguments.length>2&&arguments[2]!==void 0?arguments[2]:il;q(this,n),S(this,"texture",null),S(this,"dirty",!1),S(this,"dirtyRangeStart",1/0),S(this,"dirtyRangeEnd",-1),S(this,"indexMap",new Map),S(this,"keys",[]),S(this,"freeIndices",[]),S(this,"nextIndex",0),this.gl=a,this.maxTextureSize=a.getParameter(a.MAX_TEXTURE_SIZE),this.TEXELS_PER_ITEM=t,this.capacity=this.roundUpToPowerOfTwo(e);var r=this.computeTextureDimensions(this.capacity);this.textureWidth=r.width,this.textureHeight=r.height,this.data=new Float32Array(this.textureWidth*this.textureHeight*4),this.createTexture()}return Y(n,[{key:"computeTextureDimensions",value:function(t){var e=t*this.TEXELS_PER_ITEM,r=Math.min(e,this.maxTextureSize),i=Math.ceil(e/r);return{width:r,height:i}}},{key:"roundUpToPowerOfTwo",value:function(t){return Math.pow(2,Math.ceil(Math.log2(Math.max(1,t))))}},{key:"createTexture",value:function(){var t=this.gl;this.texture=t.createTexture(),t.activeTexture(t.TEXTURE0),t.bindTexture(t.TEXTURE_2D,this.texture),t.texImage2D(t.TEXTURE_2D,0,t.RGBA32F,this.textureWidth,this.textureHeight,0,t.RGBA,t.FLOAT,this.data),t.texParameteri(t.TEXTURE_2D,t.TEXTURE_MIN_FILTER,t.NEAREST),t.texParameteri(t.TEXTURE_2D,t.TEXTURE_MAG_FILTER,t.NEAREST),t.texParameteri(t.TEXTURE_2D,t.TEXTURE_WRAP_S,t.CLAMP_TO_EDGE),t.texParameteri(t.TEXTURE_2D,t.TEXTURE_WRAP_T,t.CLAMP_TO_EDGE),t.bindTexture(t.TEXTURE_2D,null)}},{key:"resize",value:function(t){if(!(t<=this.capacity)){var e=this.roundUpToPowerOfTwo(Math.ceil(t*ol)),r=this.gl,i=this.computeTextureDimensions(e),o=new Float32Array(i.width*i.height*4);o.set(this.data),this.texture&&r.deleteTexture(this.texture),this.data=o,this.capacity=e,this.textureWidth=i.width,this.textureHeight=i.height,this.createTexture(),this.dirty=!0,this.dirtyRangeStart=0,this.dirtyRangeEnd=this.nextIndex}}},{key:"allocate",value:function(t){var e=this.indexMap.get(t);if(e!==void 0)return e;var r;return this.freeIndices.length>0?r=this.freeIndices.pop():(r=this.nextIndex++,r>=this.capacity&&this.resize(r+1)),this.indexMap.set(t,r),this.keys[r]=t,r}},{key:"free",value:function(t){var e=this.indexMap.get(t);if(e!==void 0){this.indexMap.delete(t),this.keys[e]=void 0,this.freeIndices.push(e);for(var r=e*this.TEXELS_PER_ITEM*4,i=0;i<this.TEXELS_PER_ITEM*4;i++)this.data[r+i]=0;this.markDirty(e)}}},{key:"getKeyAt",value:function(t){return this.keys[t]}},{key:"getIndex",value:function(t){var e;return(e=this.indexMap.get(t))!==null&&e!==void 0?e:-1}},{key:"has",value:function(t){return this.indexMap.has(t)}},{key:"markDirty",value:function(t){this.dirty=!0,this.dirtyRangeStart=Math.min(this.dirtyRangeStart,t),this.dirtyRangeEnd=Math.max(this.dirtyRangeEnd,t+1)}},{key:"upload",value:function(){if(!(!this.dirty||!this.texture)){var t=this.gl,e=this.textureWidth;t.activeTexture(t.TEXTURE0),t.bindTexture(t.TEXTURE_2D,this.texture);var r=this.dirtyRangeStart*this.TEXELS_PER_ITEM,i=Math.min(this.dirtyRangeEnd*this.TEXELS_PER_ITEM,this.capacity*this.TEXELS_PER_ITEM);if(r<i)for(var o=Math.floor(r/e),s=Math.floor((i-1)/e),l=o;l<=s;l++){var u=l*e,d=Math.min(u+e,this.capacity*this.TEXELS_PER_ITEM),c=Math.max(r,u),f=Math.min(i,d);if(c<f){var h=c-u,v=f-c,p=this.data.subarray(c*4,f*4);t.texSubImage2D(t.TEXTURE_2D,0,h,l,v,1,t.RGBA,t.FLOAT,p)}}t.bindTexture(t.TEXTURE_2D,null),this.dirty=!1,this.dirtyRangeStart=1/0,this.dirtyRangeEnd=-1}}},{key:"bind",value:function(t){var e=this.gl;e.activeTexture(e.TEXTURE0+t),e.bindTexture(e.TEXTURE_2D,this.texture)}},{key:"getTexture",value:function(){return this.texture}},{key:"getCapacity",value:function(){return this.capacity}},{key:"getTextureWidth",value:function(){return this.textureWidth}},{key:"getTextureHeight",value:function(){return this.textureHeight}},{key:"getTexelsPerItem",value:function(){return this.TEXELS_PER_ITEM}},{key:"getCount",value:function(){return this.indexMap.size}},{key:"getHighWaterMark",value:function(){return this.nextIndex}},{key:"isDirty",value:function(){return this.dirty}},{key:"clear",value:function(){this.indexMap.clear(),this.keys=[],this.freeIndices=[],this.nextIndex=0,this.data.fill(0),this.dirty=!0,this.dirtyRangeStart=0,this.dirtyRangeEnd=this.capacity}},{key:"restore",value:function(){this.createTexture(),this.dirty=!1,this.dirtyRangeStart=1/0,this.dirtyRangeEnd=-1}},{key:"kill",value:function(){this.texture&&(this.gl.deleteTexture(this.texture),this.texture=null),this.indexMap.clear(),this.keys=[],this.freeIndices=[]}}])})();function me(n){var a={},t={},e=0,r=M(n),i;try{for(r.s();!(i=r.n()).done;){var o=i.value,s=M(o.attributes),l;try{for(s.s();!(l=s.n()).done;){var u=l.value,d=u.name.replace(/^a_/,"");d in a||(a[d]=e,t[d]=u,e+=u.size)}}catch(c){s.e(c)}finally{s.f()}}}catch(c){r.e(c)}finally{r.f()}return{floatsPerItem:e,texelsPerItem:Math.max(1,Math.ceil(e/4)),offsets:a,specs:t}}var Bn=(function(n){function a(t,e,r){var i;return q(this,a),i=ne(this,a,[t,e.texelsPerItem,r]),i.floatsPerItem=e.floatsPerItem,i}return ae(a,n),Y(a,[{key:"updateAllAttributes",value:function(e,r){var i=this.indexMap.get(e);i===void 0&&(i=this.allocate(e));for(var o=i*this.TEXELS_PER_ITEM*4,s=Math.min(r.length,this.floatsPerItem),l=0;l<s;l++)this.data[o+l]=r[l];this.markDirty(i)}},{key:"updateAllAttributesAtRow",value:function(e,r){e>=this.capacity&&this.resize(e+1);for(var i=e*this.TEXELS_PER_ITEM*4,o=Math.min(r.length,this.floatsPerItem),s=0;s<o;s++)this.data[i+s]=r[s];this.markDirty(e)}}])})(Ot);function Wn(n,a,t){for(var e=[],r=new Set,i=0;i<n.length;i++){var o=n[i],s=M(o.attributes),l;try{for(s.s();!(l=s.n()).done;){var u=l.value,d=u.name.replace(/^a_/,"");if(!r.has(d)){r.add(d);var c=a.offsets[d];if(c!==void 0){var f=t?.get(i);e.push({sourceKey:u.source||d,packedOffset:c,size:u.size,isColor:u.size===4&&!!u.normalized,defaultNum:typeof u.defaultValue=="number"?u.defaultValue:u.defaultValue===!0?1:0,defaultColor:typeof u.defaultValue=="string"?u.defaultValue:"",sourceIndex:i,hasLifecycleHook:!!(f!=null&&f.getAttributeData)})}}}}catch(h){s.e(h)}finally{s.f()}}return e}function Un(n,a,t,e,r,i){t.fill(0);for(var o=0,s=n.length;o<s;o++){var l=n[o],u=l.packedOffset,d=void 0;if(l.hasLifecycleHook){var c=r.get(l.sourceIndex-i);d=c.getAttributeData(a,l.sourceKey),d===null&&(d=a[l.sourceKey])}else d=a[l.sourceKey];if(l.isColor){var f=typeof d=="string"?d:l.defaultColor||e,h=ke(f),v=Z(h,4),p=v[0],m=v[1],g=v[2],b=v[3];t[u]=p/255,t[u+1]=m/255,t[u+2]=g/255,t[u+3]=b/255}else if(l.size===1)t[u]=typeof d=="number"?d:typeof d=="boolean"?d?1:0:l.defaultNum;else{var y=Array.isArray(d)?d:null;if(y)for(var _=0;_<l.size;_++){var x;t[u+_]=(x=y[_])!==null&&x!==void 0?x:0}}}}var Dn=["r","g","b","a"];function gt(n,a){var t=n.offsets,e=n.specs,r=n.texelsPerItem,i=n.floatsPerItem,o=Object.keys(t);if(o.length===0||i===0)return{fetchCode:"",varyingAssignments:""};var s=a.varPrefix,l=a.baseTexelExpr,u=a.textureWidthUniform,d=a.textureSamplerUniform,c=a.outputPrefix,f=c===void 0?"v_":c,h=[];h.push("  int ".concat(s,"BaseTexel = ").concat(l,";")),h.push("");for(var v=0;v<r;v++)h.push("  ivec2 ".concat(s,"Coord").concat(v," = ivec2((").concat(s,"BaseTexel + ").concat(v,") % ").concat(u,", (").concat(s,"BaseTexel + ").concat(v,") / ").concat(u,");")),h.push("  vec4 ".concat(s,"Texel").concat(v," = texelFetch(").concat(d,", ").concat(s,"Coord").concat(v,", 0);"));h.push("");for(var p=[],m=function(){var _=b[g],x=e[_],T=t[_],R=Math.floor(T/4),E=T%4,C="".concat(s,"Texel").concat(R),D="".concat(s,"Texel").concat(R+1),P="".concat(s,"Fetched_").concat(_);if(x.size===1)h.push("  float ".concat(P," = ").concat(C,".").concat(Dn[E],";"));else if(x.size===4&&E===0)h.push("  vec4 ".concat(P," = ").concat(C,";"));else{var w=E+x.size;if(w<=4){var F="vec".concat(x.size),A=Dn.slice(E,w).join("");h.push("  ".concat(F," ").concat(P," = ").concat(C,".").concat(A,";"))}else{var L=x.size===4?"vec4":"vec".concat(x.size),I=Dn.slice(E).map(function(z){return"".concat(C,".").concat(z)}),k=Dn.slice(0,w-4).map(function(z){return"".concat(D,".").concat(z)}),N=[].concat(V(I),V(k)).join(", ");h.push("  ".concat(L," ").concat(P," = ").concat(L,"(").concat(N,");"))}}p.push("  ".concat(f).concat(_," = ").concat(P,";"))},g=0,b=o;g<b.length;g++)m();return{fetchCode:h.join(`
`),varyingAssignments:p.join(`
`)}}function Na(n,a,t){if(!(!a||t.type==="sampler2D"))switch(t.type){case"float":n.uniform1f(a,t.value);break;case"int":case"bool":n.uniform1i(a,t.value);break;case"vec2":n.uniform2fv(a,t.value);break;case"vec3":n.uniform3fv(a,t.value);break;case"vec4":n.uniform4fv(a,t.value);break;case"mat3":n.uniformMatrix3fv(a,!1,t.value);break;case"mat4":n.uniformMatrix4fv(a,!1,t.value);break}}var sl=S(S(S(S(S(S(S(S({},WebGL2RenderingContext.BOOL,1),WebGL2RenderingContext.BYTE,1),WebGL2RenderingContext.UNSIGNED_BYTE,1),WebGL2RenderingContext.SHORT,2),WebGL2RenderingContext.UNSIGNED_SHORT,2),WebGL2RenderingContext.INT,4),WebGL2RenderingContext.UNSIGNED_INT,4),WebGL2RenderingContext.FLOAT,4);function wn(n){var a=n.match(/^(#version[^\n]*\n)/);return a?a[1]+`#define PICKING_MODE
`+n.slice(a[1].length):`#define PICKING_MODE
`+n}var Ve=(function(){function n(a,t,e){q(this,n),S(this,"floats",new Float32Array),S(this,"ints",new Uint32Array),S(this,"constantArray",new Float32Array),S(this,"capacity",0),S(this,"verticesCount",0),S(this,"bufferGeneration",0),S(this,"uploadedGeneration",new Map),S(this,"constantBufferGeneration",0),S(this,"uploadedConstantGeneration",new Map),S(this,"renderOffset",0),S(this,"renderCount",-1),S(this,"debugStats",{drawCalls:0,verticesDrawn:0,bufferUploadBytes:0}),S(this,"shadersLogged",!1),S(this,"pickProgram",null);var r=this.getDefinition();if(this.VERTICES=r.VERTICES,this.VERTEX_SHADER_SOURCE=r.VERTEX_SHADER_SOURCE,this.FRAGMENT_SHADER_SOURCE=r.FRAGMENT_SHADER_SOURCE,this.UNIFORMS=r.UNIFORMS,this.ATTRIBUTES=r.ATTRIBUTES,this.METHOD=r.METHOD,this.CONSTANT_ATTRIBUTES="CONSTANT_ATTRIBUTES"in r?r.CONSTANT_ATTRIBUTES:[],this.CONSTANT_DATA="CONSTANT_DATA"in r?r.CONSTANT_DATA:[],this.isInstanced="CONSTANT_ATTRIBUTES"in r,this.ATTRIBUTES_ITEMS_COUNT=Fn(this.ATTRIBUTES),this.STRIDE=this.VERTICES*this.ATTRIBUTES_ITEMS_COUNT,this.renderer=e,this.normalProgram=this.getProgramInfo("normal",a,r.VERTEX_SHADER_SOURCE,r.FRAGMENT_SHADER_SOURCE,null),this.pickProgram=this.getProgramInfo("pick",a,wn(r.VERTEX_SHADER_SOURCE),wn(r.FRAGMENT_SHADER_SOURCE),null),this.isInstanced){var i=Fn(this.CONSTANT_ATTRIBUTES);if(this.CONSTANT_DATA.length!==this.VERTICES)throw new Error("Program: error while getting constant data (expected ".concat(this.VERTICES," items, received ").concat(this.CONSTANT_DATA.length," instead)"));this.constantArray=new Float32Array(this.CONSTANT_DATA.length*i);for(var o=0;o<this.CONSTANT_DATA.length;o++){var s=this.CONSTANT_DATA[o];if(s.length!==i)throw new Error("Program: error while getting constant data (one vector has ".concat(s.length," items instead of ").concat(i,")"));for(var l=0;l<s.length;l++)this.constantArray[o*i+l]=s[l]}this.STRIDE=this.ATTRIBUTES_ITEMS_COUNT}}return Y(n,[{key:"kill",value:function(){Da(this.normalProgram),this.pickProgram&&Da(this.pickProgram)}},{key:"resetDebugStats",value:function(){this.debugStats.drawCalls=0,this.debugStats.verticesDrawn=0,this.debugStats.bufferUploadBytes=0}},{key:"getProgramInfo",value:function(t,e,r,i,o){var s=e.createBuffer();if(s===null)throw new Error("Program: error while creating the WebGL buffer.");var l=In(e,r),u=Nn(e,i),d=zn(e,[l,u]),c={};this.UNIFORMS.forEach(function(v){var p=e.getUniformLocation(d,v);p&&(c[v]=p)});var f={};this.ATTRIBUTES.forEach(function(v){f[v.name]=e.getAttribLocation(d,v.name)});var h;if(this.isInstanced&&(this.CONSTANT_ATTRIBUTES.forEach(function(v){f[v.name]=e.getAttribLocation(d,v.name)}),h=e.createBuffer(),h===null))throw new Error("Program: error while creating the WebGL constant buffer.");return{name:t,program:d,gl:e,frameBuffer:o,buffer:s,constantBuffer:h||{},uniformLocations:c,attributeLocations:f,isPicking:t==="pick",vertexShader:l,fragmentShader:u}}},{key:"bindProgram",value:function(t){var e=this,r=0,i=t.gl,o=t.buffer;if(this.isInstanced){if(i.bindBuffer(i.ARRAY_BUFFER,t.constantBuffer),r=0,this.CONSTANT_ATTRIBUTES.forEach(function(d){return r+=e.bindAttribute(d,t,r,!1)}),this.uploadedConstantGeneration.get(t.constantBuffer)!==this.constantBufferGeneration){var l;i.bufferData(i.ARRAY_BUFFER,this.constantArray,i.STATIC_DRAW),this.uploadedConstantGeneration.set(t.constantBuffer,this.constantBufferGeneration),(l=this.renderer)!==null&&l!==void 0&&l.getSetting("DEBUG_logRenderStats")&&(this.debugStats.bufferUploadBytes+=this.constantArray.byteLength)}if(i.bindBuffer(i.ARRAY_BUFFER,t.buffer),r=this.renderOffset*this.ATTRIBUTES_ITEMS_COUNT*Float32Array.BYTES_PER_ELEMENT,this.ATTRIBUTES.forEach(function(d){return r+=e.bindAttribute(d,t,r,!0)}),this.uploadedGeneration.get(o)!==this.bufferGeneration){var u;i.bufferData(i.ARRAY_BUFFER,this.floats,i.DYNAMIC_DRAW),this.uploadedGeneration.set(o,this.bufferGeneration),(u=this.renderer)!==null&&u!==void 0&&u.getSetting("DEBUG_logRenderStats")&&(this.debugStats.bufferUploadBytes+=this.floats.byteLength)}}else if(i.bindBuffer(i.ARRAY_BUFFER,o),r=0,this.ATTRIBUTES.forEach(function(d){return r+=e.bindAttribute(d,t,r)}),this.uploadedGeneration.get(o)!==this.bufferGeneration){var s;i.bufferData(i.ARRAY_BUFFER,this.floats,i.DYNAMIC_DRAW),this.uploadedGeneration.set(o,this.bufferGeneration),(s=this.renderer)!==null&&s!==void 0&&s.getSetting("DEBUG_logRenderStats")&&(this.debugStats.bufferUploadBytes+=this.floats.byteLength)}i.bindBuffer(i.ARRAY_BUFFER,null)}},{key:"unbindProgram",value:function(t){var e=this;this.isInstanced?(this.CONSTANT_ATTRIBUTES.forEach(function(r){return e.unbindAttribute(r,t,!1)}),this.ATTRIBUTES.forEach(function(r){return e.unbindAttribute(r,t,!0)})):this.ATTRIBUTES.forEach(function(r){return e.unbindAttribute(r,t)})}},{key:"bindAttribute",value:function(t,e,r,i){var o=sl[t.type];if(typeof o!="number")throw new Error('Program.bind: yet unsupported attribute type "'.concat(t.type,'"'));var s=e.attributeLocations[t.name],l=e.gl;if(s!==-1){l.enableVertexAttribArray(s);var u=this.isInstanced?(i?this.ATTRIBUTES_ITEMS_COUNT:Fn(this.CONSTANT_ATTRIBUTES))*Float32Array.BYTES_PER_ELEMENT:this.ATTRIBUTES_ITEMS_COUNT*Float32Array.BYTES_PER_ELEMENT;l.vertexAttribPointer(s,t.size,t.type,t.normalized||!1,u,r),this.isInstanced&&i&&l.vertexAttribDivisor(s,1)}return t.size*o}},{key:"unbindAttribute",value:function(t,e,r){var i=e.attributeLocations[t.name],o=e.gl;i!==-1&&(o.disableVertexAttribArray(i),this.isInstanced&&r&&o.vertexAttribDivisor(i,0))}},{key:"reallocate",value:function(t){t!==this.capacity&&(this.capacity=t,this.verticesCount=this.VERTICES*t,this.floats=new Float32Array(this.isInstanced?this.capacity*this.ATTRIBUTES_ITEMS_COUNT:this.verticesCount*this.ATTRIBUTES_ITEMS_COUNT),this.ints=new Uint32Array(this.floats.buffer),this.invalidateBuffers())}},{key:"invalidateBuffers",value:function(){this.bufferGeneration++,this.constantBufferGeneration++}},{key:"hasNothingToRender",value:function(){return this.verticesCount===0}},{key:"setTypedUniform",value:function(t,e){var r;Na(e.gl,(r=e.uniformLocations[t.name])!==null&&r!==void 0?r:null,t)}},{key:"renderProgram",value:function(t,e){var r=e.gl,i=e.program,o=e.isPicking;o?r.disable(r.BLEND):r.enable(r.BLEND),r.useProgram(i),this.setUniforms(t,e),this.drawWebGL(this.METHOD,e)}},{key:"render",value:function(t,e,r){var i;if(!this.shadersLogged&&(i=this.renderer)!==null&&i!==void 0&&i.getSetting("DEBUG_logShaders")&&(this.shadersLogged=!0,console.log("[sigma] DEBUG_logShaders: ".concat(this.constructor.name),{normal:{vertexShaderSource:this.VERTEX_SHADER_SOURCE,fragmentShaderSource:this.FRAGMENT_SHADER_SOURCE},pick:{vertexShaderSource:wn(this.VERTEX_SHADER_SOURCE),fragmentShaderSource:wn(this.FRAGMENT_SHADER_SOURCE)}})),!this.hasNothingToRender()){this.renderOffset=e??0,this.renderCount=r??-1;var o=this.normalProgram.gl;if(o.bindFramebuffer(o.FRAMEBUFFER,null),o.viewport(0,0,t.width*t.pixelRatio,t.height*t.pixelRatio),this.bindProgram(this.normalProgram),this.renderProgram(t,this.normalProgram),this.unbindProgram(this.normalProgram),this.pickProgram&&t.pickingFrameBuffer){var s=Math.ceil(t.width*t.pixelRatio/t.downSizingRatio),l=Math.ceil(t.height*t.pixelRatio/t.downSizingRatio);o.bindFramebuffer(o.FRAMEBUFFER,t.pickingFrameBuffer),o.viewport(0,0,s,l),this.bindProgram(this.pickProgram),this.renderProgram(t,this.pickProgram),this.unbindProgram(this.pickProgram),o.bindFramebuffer(o.FRAMEBUFFER,null),o.viewport(0,0,t.width*t.pixelRatio,t.height*t.pixelRatio)}}}},{key:"drawWebGL",value:function(t,e){var r,i=e.gl,o=this.renderCount>=0?this.renderCount:this.capacity;(r=this.renderer)!==null&&r!==void 0&&r.getSetting("DEBUG_logRenderStats")&&(this.debugStats.drawCalls++,this.debugStats.verticesDrawn+=o*this.VERTICES),this.isInstanced?i.drawArraysInstanced(t,0,this.VERTICES,o):i.drawArrays(t,this.renderOffset*this.VERTICES,o*this.VERTICES)}}])})(),je=2,Bt=7,Ci={below:0,above:1,left:2,right:3};function ll(){var n=`#version 300 es
precision highp float;

uniform mat3 u_matrix;
uniform vec2 u_resolution;
uniform float u_labelPixelSnapping;
uniform float u_sizeRatio;
uniform float u_correctionRatio;
uniform float u_cameraAngle;
uniform float u_pixelRatio;
uniform float u_labelMargin;
uniform float u_zoomLabelSizeRatio;

uniform sampler2D u_nodeDataTexture;
uniform int u_nodeDataTextureWidth;
uniform sampler2D u_nodeFrameTexture;
uniform int u_nodeFrameTextureWidth;

// Atlas size is fixed at 2048\xD72048 \u2014 matches AttachmentManager.ATLAS_SIZE.
uniform sampler2D u_atlasTexture;
const vec2 u_atlasSize = vec2(2048.0);

// Per-instance
in float a_nodeIndex;           // node-data texture index
in vec4 a_atlasRect;            // x, y, width, height in atlas pixels
in vec2 a_attachmentSize;       // attachment dimensions (CSS px)
in float a_positionMode;        // label position: 0=right 1=left 2=above 3=below 4=over
in float a_attachmentPlacement; // 0=below 1=above 2=left 3=right (relative to label)
in float a_labelWidth;          // label width (CSS px)
in float a_labelHeight;         // label height: font line box (CSS px)
in float a_textHeight;          // actual glyph height (CSS px)
in float a_labelAngle;          // label rotation angle (radians)

// Per-vertex (constant)
in vec2 a_quadCorner;           // [-1,-1], [1,-1], [-1,1], [1,1]

out vec2 v_texCoord;

`.concat(we,`
`).concat($e,`
`).concat(rt,`
`).concat(Ia,`
`).concat(Ti,`

void main() {
  int nodeIdx = int(a_nodeIndex);

  // Node data: (x, y, size, shapeId).
  vec4 nodeData = readNodeData(u_nodeDataTexture, u_nodeDataTextureWidth, nodeIdx);
  vec2 nodePos = nodeData.xy;
  float nodeSize = nodeData.z;

  // Normalized edge distance from the shared frame texture (the frame-pass ran
  // the SDF search once; we just read the result).
  float edgeDist = readFrameTexel(u_nodeFrameTexture, u_nodeFrameTextureWidth, nodeIdx).r;

  // Per-node label rotation alignment: 0 = viewport, 1 = label turns with camera.
  float labelRotation = readNodeFlags(u_nodeDataTexture, u_nodeDataTextureWidth, nodeIdx).g;

  vec3 nodeClip = u_matrix * vec3(nodePos, 1.0);

  // Node radius in physical pixels (matches label/background).
  float matrixScaleX = length(vec2(u_matrix[0][0], u_matrix[1][0]));
  float nodeRadiusGraphSpace = nodeSize * u_correctionRatio / u_sizeRatio * 2.0;
  float nodeRadiusPixels = nodeRadiusGraphSpace * matrixScaleX * u_resolution.x / 2.0;

  // CSS-px inputs -> physical px, scaled by the zoom-dependent label ratio, so
  // the attachment stays glued to the label box exactly as the label scales.
  float zoomScale = u_zoomLabelSizeRatio;
  vec2 labelHalf = vec2(a_labelWidth, a_labelHeight) * 0.5 * zoomScale * u_pixelRatio;
  vec2 attachHalf = a_attachmentSize * 0.5 * zoomScale * u_pixelRatio;
  float gap = `).concat(je.toFixed(1),` * zoomScale * u_pixelRatio;
  float labelMargin = u_labelMargin * zoomScale * u_pixelRatio;

  // Graph-aligned labels add the camera angle so the attachment orbits with the box.
  mat2 labelRotMat = rotate2D(a_labelAngle - labelRotation * u_cameraAngle);

  // Label box center relative to the node center (pre-rotation). The shape-aware
  // edge distance comes from the frame texture, so placement matches the label.
  vec2 boxCenter = vec2(0.0);
  if (a_positionMode < 4.0) {
    float labelStart = nodeRadiusPixels * edgeDist + labelMargin;
    float textHalf = a_textHeight * 0.5 * zoomScale * u_pixelRatio;
    boxCenter = labelBoxCenter(a_positionMode, labelStart, labelHalf, textHalf);
  }

  // Horizontal anchor of below/above attachments tracks the label position, so
  // the attachment hangs from the label edge nearest the node (or is centered
  // when the label itself is node-centered): right->left, left->right, else center.
  float anchorX = 0.0;
  if (a_positionMode < 0.5) anchorX = -labelHalf.x + attachHalf.x;       // right label
  else if (a_positionMode < 1.5) anchorX = labelHalf.x - attachHalf.x;   // left label

  // Attachment center relative to the box (pre-rotation, Y-down). This offset
  // depends only on the box, the gap and the attachment size \u2014 never the shape.
  vec2 attachCenter;
  if (a_attachmentPlacement < 0.5) {
    // below
    attachCenter = boxCenter + vec2(anchorX, labelHalf.y + gap + attachHalf.y);
  } else if (a_attachmentPlacement < 1.5) {
    // above
    attachCenter = boxCenter + vec2(anchorX, -(labelHalf.y + gap + attachHalf.y));
  } else if (a_attachmentPlacement < 2.5) {
    // left, top-aligned
    attachCenter = boxCenter + vec2(-(labelHalf.x + gap + attachHalf.x), -labelHalf.y + attachHalf.y);
  } else {
    // right, top-aligned
    attachCenter = boxCenter + vec2(labelHalf.x + gap + attachHalf.x, -labelHalf.y + attachHalf.y);
  }

  // Rotate the whole assembly by the label angle, around the node center.
  vec2 rotatedCenter = labelRotMat * attachCenter;
  vec2 cornerOffset = labelRotMat * (a_quadCorner * attachHalf);

  // Node center in screen px (Y-down).
  vec2 nodeScreen = vec2(
    (nodeClip.x + 1.0) * u_resolution.x,
    (1.0 - nodeClip.y) * u_resolution.y
  ) * 0.5;

  // Snap node center to the pixel grid so label/backdrop/attachment move as one.
  vec2 snapDelta = (round(nodeScreen) - nodeScreen) * u_labelPixelSnapping;

  // Snap the quad's top-left to integer pixels so atlas texels map 1:1.
  vec2 centerScreen = nodeScreen + rotatedCenter + snapDelta;
  vec2 topLeft = centerScreen - attachHalf;
  topLeft = mix(topLeft, round(topLeft), u_labelPixelSnapping);
  centerScreen = topLeft + attachHalf;

  vec2 vertexScreen = centerScreen + cornerOffset;
  gl_Position = vec4(
    vertexScreen.x * 2.0 / u_resolution.x - 1.0,
    1.0 - vertexScreen.y * 2.0 / u_resolution.y,
    0.0, 1.0
  );

  vec2 texOrigin = a_atlasRect.xy / u_atlasSize;
  vec2 texSize = a_atlasRect.zw / u_atlasSize;
  vec2 uv = (a_quadCorner + 1.0) / 2.0;
  v_texCoord = texOrigin + uv * texSize;
}
`);return n}var ul=`#version 300 es
precision highp float;

uniform sampler2D u_atlasTexture;

in vec2 v_texCoord;

layout(location = 0) out vec4 fragColor;
#ifdef PICKING_MODE
layout(location = 1) out vec4 pickColor;
#endif

void main() {
  // Canvas textures are premultiplied; output directly for (ONE, 1-SRC_ALPHA) blending
  vec4 color = texture(u_atlasTexture, v_texCoord);
  if (color.a < 0.01) discard;
  fragColor = color;
#ifdef PICKING_MODE
  pickColor = vec4(0.0); // Attachments are not pickable
#endif
}
`;function dl(n,a,t,e){var r,i,o=e.label,s=o===void 0?{}:o,l=(r=s.margin)!==null&&r!==void 0?r:at,u=(i=s.zoomToLabelSizeRatioFunction)!==null&&i!==void 0?i:function(){return 1},d=ll(),c=ul,f=(function(h){function v(){var p;q(this,v);for(var m=arguments.length,g=new Array(m),b=0;b<m;b++)g[b]=arguments[b];return p=ne(this,v,V(g)),S(p,"totalCount",0),S(p,"bufferCapacity",0),p}return ae(v,h),Y(v,[{key:"getDefinition",value:function(){var m=WebGL2RenderingContext,g=m.FLOAT,b=m.TRIANGLE_STRIP;return{VERTICES:4,VERTEX_SHADER_SOURCE:d,FRAGMENT_SHADER_SOURCE:c,METHOD:b,UNIFORMS:["u_matrix","u_resolution","u_labelPixelSnapping","u_sizeRatio","u_correctionRatio","u_cameraAngle","u_pixelRatio","u_labelMargin","u_zoomLabelSizeRatio","u_nodeDataTexture","u_nodeDataTextureWidth","u_minNodeSize","u_nodeFrameTexture","u_nodeFrameTextureWidth","u_atlasTexture"],ATTRIBUTES:[{name:"a_nodeIndex",size:1,type:g},{name:"a_atlasRect",size:4,type:g},{name:"a_attachmentSize",size:2,type:g},{name:"a_positionMode",size:1,type:g},{name:"a_attachmentPlacement",size:1,type:g},{name:"a_labelWidth",size:1,type:g},{name:"a_labelHeight",size:1,type:g},{name:"a_textHeight",size:1,type:g},{name:"a_labelAngle",size:1,type:g}],CONSTANT_ATTRIBUTES:[{name:"a_quadCorner",size:2,type:g}],CONSTANT_DATA:[[-1,-1],[1,-1],[-1,1],[1,1]]}}},{key:"processAttachment",value:function(m,g){var b=this.floats,y=m*this.STRIDE;b[y++]=g.nodeIndex,b[y++]=g.atlasX,b[y++]=g.atlasY,b[y++]=g.atlasW,b[y++]=g.atlasH,b[y++]=g.attachWidth,b[y++]=g.attachHeight,b[y++]=g.positionMode,b[y++]=g.attachmentPlacement,b[y++]=g.labelWidth,b[y++]=g.labelHeight,b[y++]=g.textHeight,b[y++]=g.labelAngle}},{key:"setUniforms",value:function(m,g){var b=g.gl,y=g.uniformLocations;b.uniformMatrix3fv(y.u_matrix,!1,m.matrix),b.uniform2f(y.u_resolution,m.width*m.pixelRatio,m.height*m.pixelRatio),b.uniform1f(y.u_labelPixelSnapping,m.labelPixelSnapping),b.uniform1f(y.u_sizeRatio,m.sizeRatio),b.uniform1f(y.u_correctionRatio,m.correctionRatio),b.uniform1f(y.u_cameraAngle,m.cameraAngle),b.uniform1f(y.u_pixelRatio,m.pixelRatio),b.uniform1f(y.u_labelMargin,v.labelMargin),b.uniform1f(y.u_zoomLabelSizeRatio,1/u(m.zoomRatio)),b.uniform1i(y.u_nodeDataTexture,m.nodeDataTextureUnit),b.uniform1i(y.u_nodeDataTextureWidth,m.nodeDataTextureWidth),b.uniform1f(y.u_minNodeSize,m.minNodeSize*m.sizeRatio),b.uniform1i(y.u_nodeFrameTexture,m.nodeFrameTextureUnit),b.uniform1i(y.u_nodeFrameTextureWidth,m.nodeFrameTextureWidth),b.uniform1i(y.u_atlasTexture,Bt)}},{key:"reallocateAttachments",value:function(m){this.totalCount=m,m>this.bufferCapacity&&(this.bufferCapacity=Math.max(m,Math.ceil(this.bufferCapacity*1.5)||10),ie(v,"reallocate",this,3)([this.bufferCapacity]))}},{key:"hasNothingToRender",value:function(){return this.totalCount===0}},{key:"drawWebGL",value:function(m,g){var b=g.gl;this.totalCount!==0&&b.drawArraysInstanced(m,0,this.VERTICES,this.totalCount)}}])})(Ve);return S(f,"labelMargin",l),new f(n,a,t)}var Ue=5;function Hn(n,a){return[].concat(V(a),V(n.map(function(t){var e;return{attributes:(e=t.attributes)!==null&&e!==void 0?e:[]}})))}function mt(n,a){var t=me(Hn(n,a)),e=new Set(n.flatMap(function(u){var d;return(d=u.attributes)!==null&&d!==void 0?d:[]}).map(function(u){return u.name.replace(/^a_/,"")})),r={},i={},o=M(e),s;try{for(o.s();!(s=o.n()).done;){var l=s.value;r[l]=t.offsets[l],i[l]=t.specs[l]}}catch(u){o.e(u)}finally{o.f()}return O(O({},t),{},{offsets:r,specs:i})}function Pi(n,a){var t=new Set(["u_matrix","u_sizeRatio","u_correctionRatio","u_cameraAngle","u_pickingPadding","u_nodeDataTexture","u_layerAttributeTexture"]),e=new Set,r=n.flatMap(function(h){return h.uniforms}).filter(function(h){return t.has(h.name)||e.has(h.name)?!1:(e.add(h.name),!0)}).map(function(h){return"uniform ".concat(h.type," ").concat(h.name,";")}).join(`
`),i=a.flatMap(function(h){return h.uniforms}).filter(function(h){return t.has(h.name)||e.has(h.name)?!1:(e.add(h.name),!0)}).map(function(h){return"uniform ".concat(h.type," ").concat(h.name,";")}).join(`
`),o=Hn(n,a),s=new Set,l=o.flatMap(function(h){return h.attributes}).filter(function(h){var v=h.name.replace(/^a_/,"");return s.has(v)?!1:(s.add(v),!0)}).map(function(h){var v=h.name.replace(/^a_/,""),p=h.size===1?"float":"vec".concat(h.size);return"out ".concat(p," v_").concat(v,";")}).join(`
`),u=gt(me(o),{varPrefix:"layer",baseTexelExpr:"nodeIdx * u_layerAttributeTexelsPerNode",textureWidthUniform:"u_layerAttributeTextureWidth",textureSamplerUniform:"u_layerAttributeTexture"}),d=u.fetchCode,c=u.varyingAssignments,f=`#version 300 es

// Standard node attributes (per instance) - minimal buffer usage
in float a_nodeIndex;  // Index into node data texture AND layer attribute texture
in vec4 a_id;          // Node ID for picking
in float a_opacity;    // Node opacity, applied once to the final fragment

// Constant attributes (per vertex, same for all instances)
in vec2 a_quadCorner;  // (-1,-1), (1,-1), (1,1), (-1,1) for quad corners

// Standard uniforms
uniform mat3 u_matrix;
uniform float u_sizeRatio;
uniform float u_correctionRatio;
uniform float u_cameraAngle;
#ifdef PICKING_MODE
uniform float u_pickingPadding;
#endif
uniform sampler2D u_nodeDataTexture;
uniform int u_nodeDataTextureWidth;

// Layer attribute texture uniforms
uniform sampler2D u_layerAttributeTexture;
uniform int u_layerAttributeTextureWidth;
uniform int u_layerAttributeTexelsPerNode;

`.concat(r,`
`).concat(i,`

// Standard varyings
out vec2 v_uv;                    // Normalized coordinates [-1, 1]
out vec4 v_id;
out float v_opacity;
out float v_antialiasingWidth;    // Width for antialiasing in UV space
out float v_pixelSize;            // Node size in pixels (for pixel-mode borders)
out float v_pixelToUV;            // Conversion factor: multiply by this to convert screen pixels to UV units
out float v_shapeId;              // Shape ID for multi-shape programs

// Layer varyings
`).concat(l,`

// Node-data fetch helpers (geometry texel + rotation-flags texel)
`).concat(we,`
`).concat($e,`

void main() {
  // Fetch node geometry: vec4(x, y, size, shapeId).
  int nodeIdx = int(a_nodeIndex);

  // Hidden nodes are flagged with a negative row by NodeProgram.process(). Push
  // the whole quad outside the clip volume: every vertex lands at the same
  // out-of-range position, so the primitive is fully clipped and rasterizes
  // nothing \u2014 neither to the frame buffer nor to the picking buffer.
  if (nodeIdx < 0) {
    gl_Position = vec4(2.0, 0.0, 0.0, 1.0);
    v_id = vec4(0.0);
    return;
  }

  vec4 nodeData = readNodeData(u_nodeDataTexture, u_nodeDataTextureWidth, nodeIdx);
  vec2 a_position = nodeData.xy;
  float a_size = nodeData.z;
  v_shapeId = nodeData.w;  // Pass shape ID to fragment shader

  // Per-node rotation alignment: 0 = viewport (screen-upright), 1 = graph.
  float nodeRotation = readNodeFlags(u_nodeDataTexture, u_nodeDataTextureWidth, nodeIdx).r;

`).concat(d,`

  // Calculate the actual size in pixels
  float size = a_size * u_correctionRatio / u_sizeRatio * 2.0;

  // In PICKING_MODE, inflate the quad by nodePickingPadding pixels on each side
  #ifdef PICKING_MODE
    float paddedSize = size + u_pickingPadding * u_correctionRatio;
    vec2 offset = a_quadCorner * paddedSize;
  #else
    vec2 offset = a_quadCorner * size;
  #endif
  // Counter-rotate the quad offset so viewport-aligned nodes stay upright as the
  // camera turns. Graph-aligned nodes (nodeRotation=1) skip it and turn with the
  // camera. The angle scales by (1 - nodeRotation) so both fall out of one path.
  {
    float ca = u_cameraAngle * (1.0 - nodeRotation);
    float c = cos(ca);
    float s = sin(ca);
    offset = mat2(c, s, -s, c) * offset;
  }
  vec2 position = a_position + offset;

  gl_Position = vec4(
    (u_matrix * vec3(position, 1)).xy,
    0,
    1
  );

  // In PICKING_MODE, UV is scaled beyond [-1, 1] to match the inflated quad
  #ifdef PICKING_MODE
    v_uv = a_quadCorner * (paddedSize / size);
  #else
    v_uv = a_quadCorner;
  #endif

  // Pass ID to fragment shader
  v_id = a_id;
  v_opacity = a_opacity;

  // Pass pixel size for layers that need pixel-mode calculations
  // Multiply by 2 because 'size' is half-width (offset from center), not full diameter
  v_pixelSize = size * 2.0;

  // Conversion factor from screen pixels to UV units
  // Same derivation as v_antialiasingWidth which represents ~1 pixel in UV space
  // P pixels in UV space = P * u_correctionRatio / size
  v_pixelToUV = u_correctionRatio / size;

  // We use an antialiasing width of 1px (so v_pixelToUV)
  v_antialiasingWidth = v_pixelToUV;

  // Pass layer attributes to fragment shader (fetched from texture)
`).concat(c,`
}
`);return f}function Fi(n,a,t){var e=arguments.length>3&&arguments[3]!==void 0?arguments[3]:!0,r=a.map(function(v,p){var m="layer_".concat(v.name),g=[].concat(V(v.attributes.map(function(b){return"v_".concat(b.name.replace(/^a_/,""))})),V(v.uniforms.map(function(b){return b.name}))).join(", ");return"  // Layer ".concat(p+1,": ").concat(v.name,`
  color = blendOver(color, `).concat(m,"(").concat(g,"));")}).join(`

`),i=new Set(["u_correctionRatio"]),o=new Set,s=n.flatMap(function(v){return v.uniforms}).filter(function(v){return i.has(v.name)||o.has(v.name)?!1:(o.add(v.name),!0)}).map(function(v){return"uniform ".concat(v.type," ").concat(v.name,";")}).join(`
`),l=a.flatMap(function(v){return v.uniforms}).filter(function(v){return i.has(v.name)||o.has(v.name)?!1:(o.add(v.name),!0)}).map(function(v){return"uniform ".concat(v.type," ").concat(v.name,";")}).join(`
`),u=new Set,d=Hn(n,a).flatMap(function(v){return v.attributes}).filter(function(v){var p=v.name.replace(/^a_/,"");return u.has(p)?!1:(u.add(p),!0)}).map(function(v){var p=v.name.replace(/^a_/,""),m=v.size===1?"float":"vec".concat(v.size);return"in ".concat(m," v_").concat(p,";")}).join(`
`),c=Gn(n),f=_i(n,t),h=`#version 300 es
precision highp float;

// Standard varyings
in vec2 v_uv;
in vec4 v_id;
in float v_opacity;
in float v_antialiasingWidth;
in float v_pixelSize;
in float v_pixelToUV;
in float v_shapeId;  // Shape ID for multi-shape programs

// Standard uniforms (needed for some layer calculations like pixel-mode borders)
uniform float u_correctionRatio;
#ifdef PICKING_MODE
uniform float u_pickingPadding;
#endif

// Shape uniforms
`.concat(s,`

// Layer uniforms
`).concat(l,`

// Layer varyings
`).concat(d,`

// Fragment output (single target - picking handled via separate pass)
out vec4 fragColor;

// LayerContext struct - provides rendering context to all layers
struct LayerContext {
  float sdf;             // Signed distance from shape boundary (negative inside)
  vec2 uv;               // UV coordinates [-1, 1], center at (0,0)
  float shapeSize;       // Effective shape size (~diameter) in UV space (1.0 - aaWidth)
  float shapeHalfSize;   // Effective shape half size (~radius) in UV space
  float pixelSize;       // Node full size (~diameter) in screen pixels
  float aaWidth;         // Anti-aliasing width for smooth transitions
  float correctionRatio; // Scaling factor for consistent rendering across zoom levels
  float pixelToUV;       // Conversion factor: multiply screen pixels by this to get UV units
  float inradiusFactor;  // Ratio of inradius to circumradius (shape depth factor)
};

LayerContext context;  // Global instance, populated before layer calls

// Alpha "over" compositing for layer blending
vec4 blendOver(vec4 bg, vec4 fg) {
  float a = fg.a;
  return vec4(mix(bg.rgb, fg.rgb, a), bg.a + a * (1.0 - bg.a));
}

// SDF shape functions
`).concat(c,`

// Shape selector function (sets context.sdf and context.inradiusFactor)
`).concat(f,`

// Layer functions
`).concat(a.map(function(v){return v.glsl}).join(`

`),`

void main() {
  // 1. Setup LayerContext (available to all layer functions)
  context.shapeSize = 1.0 - v_antialiasingWidth;
  context.shapeHalfSize = context.shapeSize * 0.5;
  context.pixelSize = v_pixelSize;
  context.uv = v_uv;
  context.aaWidth = v_antialiasingWidth;
  context.correctionRatio = u_correctionRatio;
  context.pixelToUV = v_pixelToUV;

  // Query shape SDF based on shapeId (sets context.sdf and context.inradiusFactor)
  queryNodeSDF(int(v_shapeId), v_uv, context.shapeSize);

  // 2. Early discard for pixels fully outside the shape (with AA margin)
  // In PICKING_MODE, allow extra fragments up to the picking padding distance
  #ifdef PICKING_MODE
    if (context.sdf > u_pickingPadding * v_pixelToUV + context.aaWidth) discard;
  #else
    if (context.sdf > context.aaWidth) discard;
  #endif

  // 3. Apply layers sequentially with "over" compositing
  vec4 color = vec4(0.0);

`).concat(r,`

  #ifdef PICKING_MODE
    // Picking pass: output node ID for pixels within the picking area.
    if (context.sdf > u_pickingPadding * v_pixelToUV) discard;
    fragColor = v_id;
  #else
`).concat(e?`    // Visual pass: apply antialiasing at shape boundary, node opacity once
    // smoothstep provides smooth transition from opaque to transparent
    float alpha = smoothstep(context.aaWidth, -context.aaWidth, context.sdf) * v_opacity;`:`    // Visual pass: hard-edged (no anti-aliasing gradient) shape boundary, node opacity applied once
    float alpha = (context.sdf < 0.0 ? 1.0 : 0.0) * v_opacity;`,`
    // Mix with transparent to fade both color AND alpha together (avoids bright halo)
    fragColor = mix(vec4(0.0), color, alpha);
  #endif
}
`);return h}function ki(n,a){var t=new Set;return t.add("u_matrix"),t.add("u_sizeRatio"),t.add("u_correctionRatio"),t.add("u_cameraAngle"),t.add("u_pickingPadding"),t.add("u_nodeDataTexture"),t.add("u_nodeDataTextureWidth"),t.add("u_minNodeSize"),t.add("u_layerAttributeTexture"),t.add("u_layerAttributeTextureWidth"),t.add("u_layerAttributeTexelsPerNode"),n.forEach(function(e){e.uniforms.forEach(function(r){return t.add(r.name)})}),a.forEach(function(e){e.uniforms.forEach(function(r){return t.add(r.name)})}),Array.from(t)}function Ii(n){var a=WebGL2RenderingContext,t=a.UNSIGNED_BYTE,e=a.FLOAT;return[{name:"a_nodeIndex",size:1,type:e},{name:"a_id",size:4,type:t,normalized:!0},{name:"a_opacity",size:1,type:e}]}function La(n){var a=n.shapes,t=n.layers,e=n.shapeGlobalIds,r=n.antialias,i=r===void 0?!0:r;return{vertexShader:Pi(a,t),fragmentShader:Fi(a,t,e,i),uniforms:ki(a,t),attributes:Ii()}}function Ni(n,a,t){var e=mt(n,a),r=e.specs;return Object.keys(r).map(function(i){return"flat ".concat(t," ").concat(r[i].size===1?"float":"vec".concat(r[i].size)," v_").concat(i,";")}).join(`
`)}function zi(n){var a,t,e=n.shapes,r=n.layers,i=n.shapeGlobalIds,o=gt(mt(e,r),{varPrefix:"nodeAttr",baseTexelExpr:"nodeIdx * u_layerAttributeTexelsPerNode",textureWidthUniform:"u_layerAttributeTextureWidth",textureSamplerUniform:"u_layerAttributeTexture"}),s=e.length===1?"float inradiusFactor = ".concat(J((a=e[0].inradiusFactor)!==null&&a!==void 0?a:1),";"):"float inradiusFactor = ".concat(J((t=e[0].inradiusFactor)!==null&&t!==void 0?t:1),`;
  switch (int(shapeId)) {
`).concat(e.map(function(u,d){var c,f=i?i[d]:d;return"    case ".concat(f,": inradiusFactor = ").concat(J((c=u.inradiusFactor)!==null&&c!==void 0?c:1),"; break;")}).join(`
`),`
    default: break;
  }`),l=`#version 300 es

in float a_nodeIndex;
in float a_labelWidth;
in float a_labelHeight;
in float a_textHeight;
in float a_positionMode;
in float a_labelAngle;
in vec4 a_backdropColor;
in vec4 a_backdropShadowColor;
in float a_backdropShadowBlur;
in float a_backdropPadding;
in vec4 a_backdropBorderColor;
in vec4 a_backdropExtra; // [borderWidth, cornerRadius, labelPadding, area]
in vec2 a_labelBoxOffset;
in vec2 a_quadCorner;

uniform mat3 u_matrix;
uniform float u_sizeRatio;
uniform float u_correctionRatio;
uniform float u_cameraAngle;
uniform vec2 u_resolution;
uniform float u_pixelRatio;
uniform float u_labelMargin;
uniform float u_zoomLabelSizeRatio;
uniform float u_labelPixelSnapping;
uniform sampler2D u_nodeDataTexture;
uniform int u_nodeDataTextureWidth;
uniform sampler2D u_nodeFrameTexture;
uniform int u_nodeFrameTextureWidth;
uniform sampler2D u_layerAttributeTexture;
uniform int u_layerAttributeTextureWidth;
uniform int u_layerAttributeTexelsPerNode;

out vec2 v_uv;
out vec2 v_nodeCenter;
out float v_nodeRadius;
out vec2 v_labelCenter;
out vec2 v_labelHalfSize;
out float v_aaWidth;
out float v_shapeId;
out float v_nodeRotation;
out float v_labelAngle;
out vec4 v_backdropColor;
out vec4 v_backdropShadowColor;
out float v_backdropShadowBlur;
out float v_backdropPadding;
out vec4 v_backdropBorderColor;
out float v_backdropBorderWidth;
out float v_backdropCornerRadius;
out float v_backdropArea;
`.concat(Ni(e,r,"out"),`

`).concat(we,`
`).concat($e,`
`).concat(rt,`

void main() {
  int nodeIdx = int(a_nodeIndex);
`).concat(o.fetchCode,`
`).concat(o.varyingAssignments,`

  // Node data: (x, y, size, shapeId). shapeId (global) is forwarded to the
  // fragment shader, which keeps the shape SDF for the outline.
  vec4 nodeData = readNodeData(u_nodeDataTexture, u_nodeDataTextureWidth, nodeIdx);
  vec2 nodePosition = nodeData.xy;
  float nodeSize = nodeData.z;
  float shapeId = nodeData.w;

  // Per-node rotation alignment (0 = viewport, 1 = graph). nodeRotation drives
  // the fragment's shape outline; labelRotation turns the label box with camera.
  vec4 nodeFlags = readNodeFlags(u_nodeDataTexture, u_nodeDataTextureWidth, nodeIdx);
  float nodeRotation = nodeFlags.r;
  float labelRotation = nodeFlags.g;
  v_nodeRotation = nodeRotation;

  `).concat(Fa,`
  // CSS pixel attributes are multiplied by u_pixelRatio to match nodeRadiusPixels,
  // which is already in physical pixels (nodeRadiusNDC * u_resolution.x / 2.0).
  float padding = a_backdropPadding * u_pixelRatio;
  float shadowBlur = a_backdropShadowBlur * u_pixelRatio;
  // Unpack a_backdropExtra: [borderWidth, cornerRadius, labelPadding, area]
  float borderWidth = a_backdropExtra.x * u_pixelRatio;
  float cornerRadius = a_backdropExtra.y * u_pixelRatio;
  float labelPad = a_backdropExtra.z * u_pixelRatio;
  float backdropArea = a_backdropExtra.w;
  // Use 2x shadowBlur so the Gaussian fully decays before the quad edge
  float totalExpansion = shadowBlur * 2.0 + borderWidth;
  float enlargedRadius = nodeRadiusPixels + padding;

  // Circumscribed radius for the quad bounds. Non-circular shapes reach past
  // their inradius out to their circumradius (= enlargedRadius / inradiusFactor),
  // in any direction once rotated. The axis-aligned quad must contain that, or
  // the fill/shadow gets clipped (square corners, triangle tip, etc.).
  `).concat(s,`
  float boundRadius = enlargedRadius / inradiusFactor;

  // Apply zoom-dependent label size scaling
  float zoomScale = u_zoomLabelSizeRatio;
  float labelW = a_labelWidth * zoomScale * u_pixelRatio;
  float labelH = a_labelHeight * zoomScale * u_pixelRatio;
  float labelMargin = u_labelMargin * zoomScale * u_pixelRatio;

  // Only apply labelPad when a label is actually present
  float effectiveLabelPad = labelW > 0.0 ? labelPad : 0.0;
  vec2 labelHalfSize = vec2(labelW * 0.5 + effectiveLabelPad, labelH * 0.5 + effectiveLabelPad);
  vec2 labelOffset = vec2(0.0);

  // Effective label angle: intrinsic angle plus the camera angle when the label
  // is graph-aligned, so the box orbits the node in lockstep with the frame-pass.
  float labelAngle = a_labelAngle - labelRotation * u_cameraAngle;
  float la_c = cos(labelAngle);
  float la_s = sin(labelAngle);
  mat2 labelRotMat = mat2(la_c, -la_s, la_s, la_c);

  vec3 nodeClip = u_matrix * vec3(nodePosition, 1.0);
  vec2 snapDelta = vec2(0.0);

  if (labelW > 0.0) {
    // labelW > 0.0 means this node's label is displayed, so the frame-pass wrote
    // its edge distance this frame.
    float edgeDistPixels = nodeRadiusPixels * readFrameTexel(u_nodeFrameTexture, u_nodeFrameTextureWidth, nodeIdx).r;
    // labelMargin matches the label shader's margin (gap from node edge to text)
    float labelStart = edgeDistPixels + labelMargin;
    // Above/below center on the actual glyph height, not the font line box, so
    // the box stays aligned with the rendered text (matches labelBoxCenter()).
    float textHalf = a_textHeight * zoomScale * u_pixelRatio * 0.5;

    // Snap node center to pixel grid so label/backdrop/attachment move as a unit
    vec2 nodeScreen = vec2(
      (nodeClip.x + 1.0) * u_resolution.x,
      (1.0 - nodeClip.y) * u_resolution.y
    ) * 0.5;
    snapDelta = (round(nodeScreen) - nodeScreen) * u_labelPixelSnapping;

    if (a_positionMode < 0.5) {
      // Right: box spans from node center to text end + padding
      float boxRightEdge = labelStart + labelW + labelPad;
      labelOffset = vec2(boxRightEdge * 0.5, 0.0);
      labelHalfSize.x = boxRightEdge * 0.5;
    } else if (a_positionMode < 1.5) {
      // Left: mirror of right
      float boxLeftEdge = labelStart + labelW + labelPad;
      labelOffset = vec2(-boxLeftEdge * 0.5, 0.0);
      labelHalfSize.x = boxLeftEdge * 0.5;
    } else if (a_positionMode < 2.5) {
      // Above: text bottom at labelStart, centered horizontally
      labelOffset = vec2(0.0, -(labelStart + textHalf));
    } else if (a_positionMode < 3.5) {
      // Below: text top at labelStart, centered horizontally
      labelOffset = vec2(0.0, labelStart + textHalf);
    }
    // over (>=4): labelOffset stays (0,0) \u2014 text centered on the node.

    // The attachment-cover shift is in label space (like the attachment itself),
    // so rotate it together with the position offset \u2014 otherwise the box drifts
    // off the attachment as the label angle grows.
    labelOffset = labelRotMat * (labelOffset + a_labelBoxOffset * zoomScale * u_pixelRatio);
  }

  // For node-only mode, zero out label dimensions
  if (backdropArea > 0.5 && backdropArea < 1.5) {
    labelHalfSize = vec2(0.0);
    labelOffset = vec2(0.0);
  }

  vec2 minBound, maxBound;

  bool hasLabelBounds = labelW > 0.0 && (backdropArea > 1.5 || backdropArea < 0.5);

  if (hasLabelBounds) {
    // Union with label bounds (area=both) or label-only bounds (area=label)
    vec2 labelMin, labelMax;

    if (a_labelAngle != 0.0) {
      vec2 corner1 = labelOffset + labelRotMat * vec2(-labelHalfSize.x, -labelHalfSize.y);
      vec2 corner2 = labelOffset + labelRotMat * vec2(labelHalfSize.x, -labelHalfSize.y);
      vec2 corner3 = labelOffset + labelRotMat * vec2(labelHalfSize.x, labelHalfSize.y);
      vec2 corner4 = labelOffset + labelRotMat * vec2(-labelHalfSize.x, labelHalfSize.y);
      labelMin = min(min(corner1, corner2), min(corner3, corner4));
      labelMax = max(max(corner1, corner2), max(corner3, corner4));
    } else {
      labelMin = labelOffset - labelHalfSize;
      labelMax = labelOffset + labelHalfSize;
    }

    if (backdropArea > 1.5) {
      // Label-only: bounds from label rect only
      minBound = labelMin - totalExpansion;
      maxBound = labelMax + totalExpansion;
    } else {
      // Both: union of node + label
      minBound = min(-vec2(boundRadius), labelMin) - totalExpansion;
      maxBound = max(vec2(boundRadius), labelMax) + totalExpansion;
    }
  } else {
    // Node-only or no visible label
    float totalRadius = boundRadius + totalExpansion;
    minBound = -vec2(totalRadius);
    maxBound = vec2(totalRadius);
  }

  vec2 quadSize = maxBound - minBound;
  vec2 quadCenter = (minBound + maxBound) * 0.5;

  vec2 localPos = quadCenter + a_quadCorner * quadSize * 0.5 + snapDelta;
  vec2 ndcOffset = localPos * 2.0 / u_resolution;
  ndcOffset.y = -ndcOffset.y;

  gl_Position = vec4(nodeClip.xy + ndcOffset, 0.0, 1.0);

  v_uv = localPos;
  v_nodeCenter = vec2(0.0);
  v_nodeRadius = nodeRadiusPixels;
  v_labelCenter = labelOffset;
  v_labelHalfSize = labelHalfSize;
  v_aaWidth = 1.0;
  v_shapeId = shapeId;
  v_labelAngle = labelAngle;
  v_backdropColor = a_backdropColor;
  v_backdropShadowColor = a_backdropShadowColor;
  v_backdropShadowBlur = a_backdropShadowBlur;
  v_backdropPadding = a_backdropPadding;
  v_backdropBorderColor = a_backdropBorderColor;
  v_backdropBorderWidth = borderWidth;
  v_backdropCornerRadius = cornerRadius;
  v_backdropArea = backdropArea;
}
`);return l}function Gi(n){var a=n.shapes,t=n.layers,e=n.shapeGlobalIds,r=Gn(a),i=pt(a).map(function(f){return"uniform ".concat(f.type," ").concat(f.name,";")}).join(`
`),o=function(h){return Mt(h,"nodeUV","1.0")},s;if(a.length===1)s="float nodeSdfNormalized = ".concat(o(a[0]),";");else{var l=a.map(function(f,h){var v=e?e[h]:h;return"    case ".concat(v,": nodeSdfNormalized = ").concat(o(f),"; break;")}).join(`
`),u=o(a[0]);s=`float nodeSdfNormalized;
  int shapeId = int(v_shapeId);
  switch (shapeId) {
`.concat(l,`
    default: nodeSdfNormalized = `).concat(u,`;
  }`)}var d=`float effectiveRadius = max(enlargedRadius - cornerRadius, 0.01);
  float ca = u_cameraAngle * v_nodeRotation;
  float ca_c = cos(ca);
  float ca_s = sin(ca);
  vec2 rotatedScreenUV = mat2(ca_c, -ca_s, ca_s, ca_c) * screenUV;
  vec2 nodeUV = vec2(rotatedScreenUV.x, -rotatedScreenUV.y) / effectiveRadius;`,c=`#version 300 es
precision highp float;

in vec2 v_uv;
in vec2 v_nodeCenter;
in float v_nodeRadius;
in vec2 v_labelCenter;
in vec2 v_labelHalfSize;
in float v_aaWidth;
in float v_shapeId;
in float v_nodeRotation;
in float v_labelAngle;
in vec4 v_backdropColor;
in vec4 v_backdropShadowColor;
in float v_backdropShadowBlur;
in float v_backdropPadding;
in vec4 v_backdropBorderColor;
in float v_backdropBorderWidth;
in float v_backdropCornerRadius;
in float v_backdropArea;
`.concat(Ni(a,t,"in"),`

uniform float u_cameraAngle;
`).concat(i,`

layout(location = 0) out vec4 fragColor;
layout(location = 1) out vec4 fragPicking;

`).concat(r,`
`).concat(Si,`
`).concat(Ei,`
`).concat(Ai,`
`).concat(Ri,`

void main() {
  vec4 backdropColor = v_backdropColor;
  vec4 shadowColor = v_backdropShadowColor;
  float shadowBlur = v_backdropShadowBlur;
  float padding = v_backdropPadding;
  vec4 borderColor = v_backdropBorderColor;
  float borderWidth = v_backdropBorderWidth;
  float cornerRadius = v_backdropCornerRadius;

  float enlargedRadius = v_nodeRadius + padding;
  vec2 screenUV = v_uv - v_nodeCenter;
  `).concat(d,`

  // Query the correct shape SDF based on shapeId
  `).concat(s,`
  float nodeSdfPixels = nodeSdfNormalized * effectiveRadius - cornerRadius;

  // Label SDF with optional corner radius and rotation
  float labelSdfPixels;
  if (v_labelHalfSize.x > 0.0) {
    vec2 labelP = v_uv - v_labelCenter;
    labelSdfPixels = sdfRoundedRotatedBox(labelP, v_labelHalfSize, v_labelAngle, cornerRadius);
  } else {
    labelSdfPixels = 10000.0;
  }

  // Select area: 0=both, 1=node, 2=label
  float combinedSdf;
  if (v_backdropArea > 1.5) {
    combinedSdf = labelSdfPixels;
  } else if (v_backdropArea > 0.5) {
    combinedSdf = nodeSdfPixels;
  } else {
    combinedSdf = min(nodeSdfPixels, labelSdfPixels);
  }

  // Fill + border composite
  float outerEdge = smoothstep(v_aaWidth, -v_aaWidth, combinedSdf);
  vec4 background;
  if (borderWidth > 0.5) {
    float innerEdge = smoothstep(v_aaWidth, -v_aaWidth, combinedSdf + borderWidth);
    float fillAlpha = innerEdge * backdropColor.a;
    vec4 fill = vec4(backdropColor.rgb * fillAlpha, fillAlpha);
    float borderAlpha = (outerEdge - innerEdge) * borderColor.a;
    vec4 border = vec4(borderColor.rgb * borderAlpha, borderAlpha);
    background = fill + border * (1.0 - fill.a);
  } else {
    float fillAlpha = outerEdge * backdropColor.a;
    background = vec4(backdropColor.rgb * fillAlpha, fillAlpha);
  }

  // Gaussian-like shadow falloff (mimics canvas shadowBlur)
  vec4 shadow = vec4(0.0);
  float sigma = shadowBlur / 2.5;
  if (sigma > 0.001) {
    float shadowDist = max(0.0, combinedSdf);
    float shadowAlpha = exp(-(shadowDist * shadowDist) / (2.0 * sigma * sigma)) * shadowColor.a;
    shadow = vec4(shadowColor.rgb * shadowAlpha, shadowAlpha);
  }

  fragColor = background + shadow * (1.0 - background.a);
  fragPicking = vec4(0.0);
}
`);return c}function Mi(n){var a=["u_matrix","u_sizeRatio","u_correctionRatio","u_cameraAngle","u_resolution","u_pixelRatio","u_labelMargin","u_zoomLabelSizeRatio","u_labelPixelSnapping","u_nodeDataTexture","u_nodeDataTextureWidth","u_minNodeSize","u_nodeFrameTexture","u_nodeFrameTextureWidth","u_layerAttributeTexture","u_layerAttributeTextureWidth","u_layerAttributeTexelsPerNode"],t=M(pt(n)),e;try{for(t.s();!(e=t.n()).done;){var r=e.value;a.includes(r.name)||a.push(r.name)}}catch(i){t.e(i)}finally{t.f()}return a}function Oi(n){return{vertexShader:zi(n),fragmentShader:Gi(n),uniforms:Mi(n.shapes)}}function Bi(n,a,t,e){var r,i,o=e.label,s=o===void 0?{}:o,l=e.shapes,u=e.layers,d=e.getAttributeTexture,c=e.shapeGlobalIds;if(l.length===0)throw new Error("createBackdropProgram: at least one shape must be provided in 'shapes'");var f=(r=s.margin)!==null&&r!==void 0?r:5,h=(i=s.zoomToLabelSizeRatioFunction)!==null&&i!==void 0?i:function(){return 1},v={shapes:l,layers:u,shapeGlobalIds:c},p=Oi(v),m=(function(g){function b(){var y;q(this,b);for(var _=arguments.length,x=new Array(_),T=0;T<_;T++)x[T]=arguments[T];return y=ne(this,b,V(x)),S(y,"totalBackdropCount",0),S(y,"bufferCapacity",0),y}return ae(b,g),Y(b,[{key:"getDefinition",value:function(){var _=WebGL2RenderingContext,x=_.FLOAT,T=_.TRIANGLE_STRIP;return{VERTICES:4,VERTEX_SHADER_SOURCE:p.vertexShader,FRAGMENT_SHADER_SOURCE:p.fragmentShader,METHOD:T,UNIFORMS:p.uniforms,ATTRIBUTES:[{name:"a_nodeIndex",size:1,type:x},{name:"a_labelWidth",size:1,type:x},{name:"a_labelHeight",size:1,type:x},{name:"a_textHeight",size:1,type:x},{name:"a_positionMode",size:1,type:x},{name:"a_labelAngle",size:1,type:x},{name:"a_backdropColor",size:4,type:x},{name:"a_backdropShadowColor",size:4,type:x},{name:"a_backdropShadowBlur",size:1,type:x},{name:"a_backdropPadding",size:1,type:x},{name:"a_backdropBorderColor",size:4,type:x},{name:"a_backdropExtra",size:4,type:x},{name:"a_labelBoxOffset",size:2,type:x}],CONSTANT_ATTRIBUTES:[{name:"a_quadCorner",size:2,type:x}],CONSTANT_DATA:[[-1,-1],[1,-1],[-1,1],[1,1]]}}},{key:"processBackdrop",value:function(_,x){var T=this.floats,R=this.STRIDE,E=_*R;T[E++]=x.nodeIndex,T[E++]=x.labelWidth,T[E++]=x.labelHeight,T[E++]=x.textHeight,T[E++]=nt[x.position],T[E++]=x.labelAngle,T[E++]=x.backdropColor[0],T[E++]=x.backdropColor[1],T[E++]=x.backdropColor[2],T[E++]=x.backdropColor[3],T[E++]=x.backdropShadowColor[0],T[E++]=x.backdropShadowColor[1],T[E++]=x.backdropShadowColor[2],T[E++]=x.backdropShadowColor[3],T[E++]=x.backdropShadowBlur,T[E++]=x.backdropPadding,T[E++]=x.backdropBorderColor[0],T[E++]=x.backdropBorderColor[1],T[E++]=x.backdropBorderColor[2],T[E++]=x.backdropBorderColor[3],T[E++]=x.backdropBorderWidth,T[E++]=x.backdropCornerRadius,T[E++]=x.backdropLabelPadding,T[E++]=x.backdropArea,T[E++]=x.labelBoxOffset[0],T[E++]=x.labelBoxOffset[1]}},{key:"setUniforms",value:function(_,x){var T=x.gl,R=x.uniformLocations;T.uniformMatrix3fv(R.u_matrix,!1,_.matrix),T.uniform1f(R.u_sizeRatio,_.sizeRatio),T.uniform1f(R.u_correctionRatio,_.correctionRatio),T.uniform1f(R.u_cameraAngle,_.cameraAngle),T.uniform2f(R.u_resolution,_.width*_.pixelRatio,_.height*_.pixelRatio),T.uniform1f(R.u_pixelRatio,_.pixelRatio),T.uniform1f(R.u_labelMargin,b.labelMargin),T.uniform1f(R.u_zoomLabelSizeRatio,1/h(_.zoomRatio)),T.uniform1f(R.u_labelPixelSnapping,_.labelPixelSnapping),T.uniform1i(R.u_nodeDataTexture,_.nodeDataTextureUnit),T.uniform1i(R.u_nodeDataTextureWidth,_.nodeDataTextureWidth),T.uniform1f(R.u_minNodeSize,_.minNodeSize*_.sizeRatio),T.uniform1i(R.u_nodeFrameTexture,_.nodeFrameTextureUnit),T.uniform1i(R.u_nodeFrameTextureWidth,_.nodeFrameTextureWidth);var E=d();R.u_layerAttributeTexture&&E&&(E.bind(Ue),T.uniform1i(R.u_layerAttributeTexture,Ue),T.uniform1i(R.u_layerAttributeTextureWidth,E.getTextureWidth()),T.uniform1i(R.u_layerAttributeTexelsPerNode,E.getTexelsPerItem()));var C=M(pt(l)),D;try{for(C.s();!(D=C.n()).done;){var P=D.value;this.setTypedUniform(P,x)}}catch(w){C.e(w)}finally{C.f()}}},{key:"hasNothingToRender",value:function(){return this.totalBackdropCount===0}},{key:"drawWebGL",value:function(_,x){var T=x.gl;this.totalBackdropCount!==0&&(this.isInstanced?T.drawArraysInstanced(_,0,this.VERTICES,this.totalBackdropCount):T.drawArrays(_,0,this.totalBackdropCount*this.VERTICES))}},{key:"reallocate",value:function(_){this.totalBackdropCount=_,_>this.bufferCapacity&&(this.bufferCapacity=Math.max(_,Math.ceil(this.bufferCapacity*1.5)||10),ie(b,"reallocate",this,3)([this.bufferCapacity]))}}])})(Ve);return S(m,"labelMargin",f),new m(n,a,t)}var za=(function(n){function a(){var t;q(this,a);for(var e=arguments.length,r=new Array(e),i=0;i<e;i++)r[i]=arguments[i];return t=ne(this,a,V(r)),S(t,"totalCharacterCount",0),S(t,"bufferCapacity",0),t}return ae(a,n),Y(a,[{key:"processLabel",value:function(e,r,i){if(i.hidden||!i.text)return 0;for(var o=i.text,s=o.length,l=0;l<s;l++){var u=o[l];this.processCharacter(r+l,i,u,l)}return s}},{key:"hasNothingToRender",value:function(){return this.totalCharacterCount===0}},{key:"drawWebGL",value:function(e,r){var i=r.gl;this.totalCharacterCount!==0&&(this.isInstanced?i.drawArraysInstanced(e,0,this.VERTICES,this.totalCharacterCount):i.drawArrays(e,0,this.totalCharacterCount*this.VERTICES))}},{key:"reallocate",value:function(e){this.totalCharacterCount=e,e>this.bufferCapacity&&(this.bufferCapacity=Math.max(e,Math.ceil(this.bufferCapacity*1.5)||1e3),ie(a,"reallocate",this,3)([this.bufferCapacity]))}}])})(Ve);function cl(){var n=`#version 300 es

in float a_nodeIndex;
in vec4 a_id;
in vec4 a_color;
in float a_labelWidth;
in float a_labelHeight;
in float a_textHeight;
in float a_positionMode;
in float a_labelAngle;
in float a_padding;
in vec2 a_quadCorner;

uniform mat3 u_matrix;
uniform float u_sizeRatio;
uniform float u_correctionRatio;
uniform float u_cameraAngle;
uniform vec2 u_resolution;
uniform float u_pixelRatio;
uniform float u_labelMargin;
uniform float u_zoomLabelSizeRatio;
uniform float u_labelPixelSnapping;
uniform float u_pickingPadding;
uniform sampler2D u_nodeDataTexture;
uniform int u_nodeDataTextureWidth;
uniform sampler2D u_nodeFrameTexture;
uniform int u_nodeFrameTextureWidth;

out vec4 v_id;
out vec4 v_color;

`.concat(we,`
`).concat($e,`
`).concat(rt,`
`).concat(Ia,`

void main() {
  int nodeIdx = int(a_nodeIndex);

  // Node data: (x, y, size, shapeId).
  vec4 nodeData = readNodeData(u_nodeDataTexture, u_nodeDataTextureWidth, nodeIdx);
  vec2 nodePosition = nodeData.xy;
  float nodeSize = nodeData.z;

  // Shape-aware edge distance, read once from the shared frame texture.
  float edgeDist = readFrameTexel(u_nodeFrameTexture, u_nodeFrameTextureWidth, nodeIdx).r;

  // Per-node label rotation alignment: 0 = viewport, 1 = label turns with camera.
  float labelRotation = readNodeFlags(u_nodeDataTexture, u_nodeDataTextureWidth, nodeIdx).g;

  `).concat(Fa,`

  float zoomScale = u_zoomLabelSizeRatio;
  float labelW = a_labelWidth * zoomScale * u_pixelRatio;
  float labelH = a_labelHeight * zoomScale * u_pixelRatio;
  float labelMargin = u_labelMargin * zoomScale * u_pixelRatio;
#ifdef PICKING_MODE
  float padding = u_pickingPadding * u_pixelRatio;
#else
  float padding = a_padding * u_pixelRatio;
#endif

  if (labelW <= 0.0) {
    gl_Position = vec4(2.0, 0.0, 0.0, 1.0);
    v_id = vec4(0.0);
    v_color = vec4(0.0);
    return;
  }

  vec2 labelHalfSize = vec2(labelW * 0.5 + padding, labelH * 0.5 + padding);
  vec2 labelOffset = vec2(0.0);

  // Graph-aligned labels add the camera angle so the rect orbits with the text.
  float labelAngle = a_labelAngle - labelRotation * u_cameraAngle;
  float la_c = cos(labelAngle);
  float la_s = sin(labelAngle);
  mat2 labelRotMat = mat2(la_c, -la_s, la_s, la_c);

  vec3 nodeClip = u_matrix * vec3(nodePosition, 1.0);
  vec2 nodeScreen = vec2(
    (nodeClip.x + 1.0) * u_resolution.x,
    (1.0 - nodeClip.y) * u_resolution.y
  ) * 0.5;
  vec2 snapDelta = (round(nodeScreen) - nodeScreen) * u_labelPixelSnapping;

  if (a_positionMode < 4.0) {
    float labelStart = nodeRadiusPixels * edgeDist + labelMargin;
    float textHalf = a_textHeight * zoomScale * u_pixelRatio * 0.5;
    // Box center uses the text half-size; the padding expands the quad below.
    labelOffset = labelRotMat * labelBoxCenter(a_positionMode, labelStart, vec2(labelW * 0.5, labelH * 0.5), textHalf);
  }

  // Rotate the rect with the label so it stays aligned with the (rotated) text.
  vec2 localPos = labelOffset + labelRotMat * (a_quadCorner * labelHalfSize);
  vec2 ndcOffset = (localPos + snapDelta) * 2.0 / u_resolution;
  ndcOffset.y = -ndcOffset.y;

  gl_Position = vec4(nodeClip.xy + ndcOffset, 0.0, 1.0);
  v_id = a_id;
  v_color = a_color;
}
`);return n}var hl=`#version 300 es
precision highp float;

in vec4 v_id;
in vec4 v_color;

out vec4 fragColor;

void main() {
  #ifdef PICKING_MODE
    fragColor = v_id;
  #else
    if (v_color.a <= 0.0) discard;
    // v_color is non-premultiplied RGBA (0-1); convert to premultiplied for blending
    fragColor = vec4(v_color.rgb * v_color.a, v_color.a);
  #endif
}
`;function fl(n,a,t,e){var r,i,o=e.label,s=o===void 0?{}:o,l=(r=s.margin)!==null&&r!==void 0?r:at,u=(i=s.zoomToLabelSizeRatioFunction)!==null&&i!==void 0?i:function(){return 1},d=cl(),c=(function(f){function h(){var v;q(this,h);for(var p=arguments.length,m=new Array(p),g=0;g<p;g++)m[g]=arguments[g];return v=ne(this,h,V(m)),S(v,"totalCount",0),S(v,"bufferCapacity",0),v}return ae(h,f),Y(h,[{key:"getDefinition",value:function(){var p=WebGL2RenderingContext,m=p.FLOAT,g=p.UNSIGNED_BYTE,b=p.TRIANGLE_STRIP;return{VERTICES:4,VERTEX_SHADER_SOURCE:d,FRAGMENT_SHADER_SOURCE:hl,METHOD:b,UNIFORMS:["u_matrix","u_sizeRatio","u_correctionRatio","u_cameraAngle","u_resolution","u_pixelRatio","u_labelMargin","u_zoomLabelSizeRatio","u_labelPixelSnapping","u_pickingPadding","u_nodeDataTexture","u_nodeDataTextureWidth","u_minNodeSize","u_nodeFrameTexture","u_nodeFrameTextureWidth"],ATTRIBUTES:[{name:"a_nodeIndex",size:1,type:m},{name:"a_id",size:4,type:g,normalized:!0},{name:"a_color",size:4,type:g,normalized:!0},{name:"a_labelWidth",size:1,type:m},{name:"a_labelHeight",size:1,type:m},{name:"a_textHeight",size:1,type:m},{name:"a_positionMode",size:1,type:m},{name:"a_labelAngle",size:1,type:m},{name:"a_padding",size:1,type:m}],CONSTANT_ATTRIBUTES:[{name:"a_quadCorner",size:2,type:m}],CONSTANT_DATA:[[-1,-1],[1,-1],[-1,1],[1,1]]}}},{key:"processLabelBackground",value:function(p,m){var g=this.floats,b=this.ints,y=p*this.STRIDE;g[y++]=m.nodeIndex,b[y++]=m.id,g[y++]=m.color,g[y++]=m.labelWidth,g[y++]=m.labelHeight,g[y++]=m.textHeight,g[y++]=m.positionMode,g[y++]=m.labelAngle,g[y++]=m.padding}},{key:"setUniforms",value:function(p,m){var g=m.gl,b=m.uniformLocations;g.uniformMatrix3fv(b.u_matrix,!1,p.matrix),g.uniform1f(b.u_sizeRatio,p.sizeRatio),g.uniform1f(b.u_correctionRatio,p.correctionRatio),g.uniform1f(b.u_cameraAngle,p.cameraAngle),g.uniform2f(b.u_resolution,p.width*p.pixelRatio,p.height*p.pixelRatio),g.uniform1f(b.u_pixelRatio,p.pixelRatio),g.uniform1f(b.u_labelMargin,h.labelMargin),g.uniform1f(b.u_zoomLabelSizeRatio,1/u(p.zoomRatio)),g.uniform1f(b.u_labelPixelSnapping,p.labelPixelSnapping),g.uniform1f(b.u_pickingPadding,p.labelPickingPadding),g.uniform1i(b.u_nodeDataTexture,p.nodeDataTextureUnit),g.uniform1i(b.u_nodeDataTextureWidth,p.nodeDataTextureWidth),g.uniform1f(b.u_minNodeSize,p.minNodeSize*p.sizeRatio),g.uniform1i(b.u_nodeFrameTexture,p.nodeFrameTextureUnit),g.uniform1i(b.u_nodeFrameTextureWidth,p.nodeFrameTextureWidth)}},{key:"hasNothingToRender",value:function(){return this.totalCount===0}},{key:"drawWebGL",value:function(p,m){var g=m.gl;this.totalCount!==0&&g.drawArraysInstanced(g.TRIANGLE_STRIP,0,this.VERTICES,this.totalCount)}},{key:"reallocate",value:function(p){this.totalCount=p,p>this.bufferCapacity&&(this.bufferCapacity=Math.max(p,Math.ceil(this.bufferCapacity*1.5)||10),ie(h,"reallocate",this,3)([this.bufferCapacity]))}}])})(Ve);return S(c,"labelMargin",l),new c(n,a,t)}var De={fontSize:64,buffer:8,radius:24,cutoff:.25,maxTextureSize:2048,debounceTimeout:100},It=2,zt=1e20;function gl(n,a,t,e,r){var i=n+r*4,o=document.createElement("canvas");o.width=i,o.height=i;var s=o.getContext("2d",{willReadFrequently:!0});return s.font="".concat(e," ").concat(t," ").concat(n,"px ").concat(a),s.textBaseline="alphabetic",s.textAlign="left",s.fillStyle="black",{ctx:s,canvasSize:i,gridOuter:new Float64Array(i*i),gridInner:new Float64Array(i*i),f:new Float64Array(i),z:new Float64Array(i+1),v:new Uint16Array(i)}}function vl(n,a,t,e,r){var i=n.ctx,o=n.canvasSize,s=i.measureText(a),l=s.width,u=s.actualBoundingBoxAscent,d=s.actualBoundingBoxDescent,c=s.actualBoundingBoxLeft,f=s.actualBoundingBoxRight,h=Math.ceil(u),v=Math.ceil(c),p=Math.max(0,Math.min(o-t,Math.ceil(c)+Math.ceil(f))),m=Math.min(o-t,h+Math.ceil(d)),g=p+2*t,b=m+2*t,y=Math.max(g*b,0),_=new Uint8ClampedArray(y),x={data:_,width:g,height:b,glyphWidth:p,glyphHeight:m,glyphTop:h,glyphLeft:v,glyphAdvance:l};if(p===0||m===0)return x;var T=n.gridInner,R=n.gridOuter;i.clearRect(t,t,p,m),i.fillText(a,t+v,t+h);var E=i.getImageData(t,t,p,m);R.fill(zt,0,y),T.fill(0,0,y);for(var C=0;C<m;C++)for(var D=0;D<p;D++){var P=E.data[4*(C*p+D)+3]/255;if(P!==0){var w=(C+t)*g+D+t;if(P===1)R[w]=0,T[w]=zt;else{var F=.5-P;R[w]=F>0?F*F:0,T[w]=F<0?F*F:0}}}ui(R,0,0,g,b,g,n.f,n.v,n.z),ui(T,t,t,p,m,g,n.f,n.v,n.z);for(var A=0;A<y;A++){var L=Math.sqrt(R[A])-Math.sqrt(T[A]);_[A]=Math.round(255-255*(L/e+r))}return x}function ui(n,a,t,e,r,i,o,s,l){for(var u=a;u<a+e;u++)di(n,t*i+u,i,r,o,s,l);for(var d=t;d<t+r;d++)di(n,d*i+a,1,e,o,s,l)}function di(n,a,t,e,r,i,o){i[0]=0,o[0]=-zt,o[1]=zt,r[0]=n[a];for(var s=1,l=0,u=0;s<e;s++){r[s]=n[a+s*t];var d=s*s;do{var c=i[l];u=(r[s]-r[c]+d-c*c)/(s-c)/2}while(u<=o[l]&&--l>-1);l++,i[l]=s,o[l]=u,o[l+1]=zt}for(var f=0,h=0;f<e;f++){for(;o[h+1]<f;)h++;var v=i[h],p=f-v;n[a+f*t]=r[v]+p*p}}var tt=(function(n){function a(){var t,e=arguments.length>0&&arguments[0]!==void 0?arguments[0]:{};return q(this,a),t=ne(this,a),S(t,"fonts",new Map),S(t,"textures",[]),S(t,"cursor",{x:0,y:0,rowHeight:0,atlasIndex:0}),S(t,"pendingGlyphs",[]),S(t,"debounceTimer",null),t.options=O(O({},De),e),t.canvas=document.createElement("canvas"),t.canvas.width=t.options.maxTextureSize,t.canvas.height=t.options.maxTextureSize,t.ctx=t.canvas.getContext("2d",{willReadFrequently:!0}),t.measureCanvas=document.createElement("canvas"),t.measureCtx=t.measureCanvas.getContext("2d"),t.textures.push(t.ctx.getImageData(0,0,1,1)),t}return ae(a,n),Y(a,[{key:"getFontKey",value:function(e){return"".concat(e.family,"-").concat(e.weight,"-").concat(e.style)}},{key:"registerFont",value:function(e){var r=this.getFontKey(e);if(this.fonts.has(r))return r;var i=gl(this.options.fontSize,e.family,e.weight,e.style,this.options.buffer);return this.fonts.set(r,{descriptor:e,generator:i,glyphs:new Map}),r}},{key:"ensureGlyphs",value:function(e,r){var i=this.fonts.get(r);if(!i)throw new Error('Font "'.concat(r,'" is not registered. Call registerFont() first.'));var o=!1,s=M(e),l;try{for(s.s();!(l=s.n()).done;){var u=l.value,d=u.codePointAt(0);d!==void 0&&(i.glyphs.has(d)||(this.pendingGlyphs.push({fontKey:r,charCode:d}),o=!0))}}catch(c){s.e(c)}finally{s.f()}o&&this.scheduleTextureGeneration()}},{key:"measureText",value:function(e,r){var i=this.fonts.get(r);if(!i)throw new Error('Font "'.concat(r,'" is not registered.'));var o=i.descriptor,s=o.family,l=o.weight,u=o.style;return this.measureCtx.font="".concat(u," ").concat(l," ").concat(this.options.fontSize,"px ").concat(s),this.measureCtx.measureText(e).width}},{key:"getGlyph",value:function(e,r){var i=this.fonts.get(r);if(i)return i.glyphs.get(e)}},{key:"getTextures",value:function(){return this.textures}},{key:"getFontCount",value:function(){return this.fonts.size}},{key:"getGlyphCount",value:function(){var e=0,r=M(this.fonts.values()),i;try{for(r.s();!(i=r.n()).done;){var o=i.value;e+=o.glyphs.size}}catch(s){r.e(s)}finally{r.f()}return e}},{key:"hasPendingGlyphs",value:function(){return this.pendingGlyphs.length>0}},{key:"flush",value:function(){this.debounceTimer&&(clearTimeout(this.debounceTimer),this.debounceTimer=null),this.generateTextures()}},{key:"destroy",value:function(){this.debounceTimer&&clearTimeout(this.debounceTimer),this.fonts.clear(),this.textures=[],this.pendingGlyphs=[],this.removeAllListeners()}},{key:"scheduleTextureGeneration",value:function(){var e=this;this.debounceTimer===null&&(this.options.debounceTimeout===null?this.generateTextures():this.debounceTimer=setTimeout(function(){e.debounceTimer=null,e.generateTextures()},this.options.debounceTimeout))}},{key:"generateTextures",value:function(){if(this.pendingGlyphs.length!==0){var e=this.options,r=e.maxTextureSize,i=e.buffer,o=e.radius,s=e.cutoff,l=M(this.pendingGlyphs),u;try{for(l.s();!(u=l.n()).done;){var d=u.value,c=d.fontKey,f=d.charCode,h=this.fonts.get(c);if(!(!h||h.glyphs.has(f))){var v=String.fromCodePoint(f),p=vl(h.generator,v,i,o,s),m=p.width,g=p.height;this.cursor.x+m+It>r&&(this.cursor.x=0,this.cursor.y+=this.cursor.rowHeight+It,this.cursor.rowHeight=0),this.cursor.y+g+It>r&&(this.finalizeCurrentTexture(),this.cursor={x:0,y:0,rowHeight:0,atlasIndex:this.cursor.atlasIndex+1},this.ctx.clearRect(0,0,r,r));for(var b=p.data,y=new Uint8ClampedArray(m*g*4),_=0;_<b.length;_++){var x=_*4;y[x]=255,y[x+1]=255,y[x+2]=255,y[x+3]=b[_]}var T=new ImageData(y,m,g);this.ctx.putImageData(T,this.cursor.x,this.cursor.y);var R={charCode:f,width:p.glyphWidth,height:p.glyphHeight,bearingX:-p.glyphLeft-i,bearingY:p.glyphTop+i,advance:p.glyphAdvance,atlasX:this.cursor.x,atlasY:this.cursor.y,atlasWidth:m,atlasHeight:g,atlasIndex:this.cursor.atlasIndex};h.glyphs.set(f,R),this.cursor.x+=m+It,this.cursor.rowHeight=Math.max(this.cursor.rowHeight,g)}}}catch(E){l.e(E)}finally{l.f()}this.finalizeCurrentTexture(),this.pendingGlyphs=[],this.emit(a.ATLAS_UPDATED_EVENT,{textures:this.textures,glyphCount:this.getGlyphCount()})}}},{key:"finalizeCurrentTexture",value:function(){var e=this.options.maxTextureSize,r=this.cursor.y>0||this.cursor.rowHeight>0,i=Math.min(e,Math.max(this.cursor.x,r?e:1)),o=Math.min(e,this.cursor.y+this.cursor.rowHeight+It),s=this.ctx.getImageData(0,0,i,o);this.cursor.atlasIndex>=this.textures.length?this.textures.push(s):this.textures[this.cursor.atlasIndex]=s}}])})(gi.EventEmitter);S(tt,"ATLAS_UPDATED_EVENT","atlasUpdated");function Wi(n){var a=n.createTexture();return a?(n.bindTexture(n.TEXTURE_2D_ARRAY,a),n.texParameteri(n.TEXTURE_2D_ARRAY,n.TEXTURE_WRAP_S,n.CLAMP_TO_EDGE),n.texParameteri(n.TEXTURE_2D_ARRAY,n.TEXTURE_WRAP_T,n.CLAMP_TO_EDGE),n.texParameteri(n.TEXTURE_2D_ARRAY,n.TEXTURE_MIN_FILTER,n.LINEAR),n.texParameteri(n.TEXTURE_2D_ARRAY,n.TEXTURE_MAG_FILTER,n.LINEAR),n.bindTexture(n.TEXTURE_2D_ARRAY,null),a):null}function Ga(n){var a=1,t=1,e=M(n),r;try{for(e.s();!(r=e.n()).done;){var i=r.value;a=Math.max(a,i.width),t=Math.max(t,i.height)}}catch(o){e.e(o)}finally{e.f()}return[a,t]}function Ui(n,a,t){var e=Ga(t),r=Z(e,2),i=r[0],o=r[1];n.bindTexture(n.TEXTURE_2D_ARRAY,a),n.texImage3D(n.TEXTURE_2D_ARRAY,0,n.RGBA,i,o,t.length,0,n.RGBA,n.UNSIGNED_BYTE,null),t.forEach(function(s,l){n.texSubImage3D(n.TEXTURE_2D_ARRAY,0,0,0,l,s.width,s.height,1,n.RGBA,n.UNSIGNED_BYTE,s.data)}),n.bindTexture(n.TEXTURE_2D_ARRAY,null)}var pl=De.fontSize;function Hi(){var n=`  // -------------------------------------------------------------------------
  // Step 3: Calculate position offset from the shared edge distance
  // -------------------------------------------------------------------------
  vec2 positionOffset = vec2(0.0);

  if (a_positionMode < 4.0) {
    vec2 screenDir = getLabelDirection(a_positionMode);
    float boundaryDistPixels = nodeRadiusPixels * edgeDist;
    positionOffset = screenDir * (boundaryDistPixels + margin);
  }`,a=`#version 300 es

// ============================================================================
// Attributes
// ============================================================================

// Per-character (instanced)
in float a_nodeIndex;        // Index into node data texture
in vec2 a_charOffset;        // Character offset from label origin (pixels)
in vec2 a_charSize;          // Character dimensions (pixels)
in vec4 a_texCoords;         // Atlas coords: (x, y, width, height) in pixels
in float a_atlasLayer;       // Atlas page holding the glyph
in vec4 a_color;             // Text color (RGBA)
in float a_margin;           // Gap between node edge and label (pixels)
in float a_positionMode;     // Position: 0=right, 1=left, 2=above, 3=below, 4=over
in float a_labelWidth;       // Total label width (pixels)
in float a_labelHeight;      // Label height (pixels)
in float a_verticalCenter;   // Vertical center offset from baseline (pixels)
in float a_textHeight;       // Actual text height: maxAscent + maxDescent (pixels)
in float a_labelAngle;       // Label rotation angle (radians)

// Per-vertex (constant quad corners)
in vec2 a_quadCorner;        // Quad corner: [-1,-1], [1,-1], [-1,1], [1,1]

// ============================================================================
// Uniforms
// ============================================================================

uniform mat3 u_matrix;
uniform float u_sizeRatio;
uniform float u_correctionRatio;
uniform float u_cameraAngle;
uniform vec2 u_resolution;
uniform vec2 u_atlasSize;
uniform sampler2D u_nodeDataTexture;
uniform int u_nodeDataTextureWidth;
uniform sampler2D u_nodeFrameTexture;
uniform int u_nodeFrameTextureWidth;
uniform float u_zoomLabelSizeRatio;
uniform float u_labelPixelSnapping;
uniform float u_pixelRatio;

// ============================================================================
// Varyings
// ============================================================================

out vec3 v_texCoord;
out vec4 v_color;
out float v_fontScale;

// ============================================================================
// Constants
// ============================================================================

const float bias = 255.0 / 254.0;
const float ATLAS_FONT_SIZE = `.concat(J(pl),`;

// ============================================================================
// Helper Functions
// ============================================================================

`).concat(we,`
`).concat($e,`
`).concat(rt,`
`).concat(ka,`

// ============================================================================
// Main
// ============================================================================

void main() {
  // -------------------------------------------------------------------------
  // Step 0: Fetch node data + shared edge distance from textures
  // -------------------------------------------------------------------------
  // Node-data texture format: vec4(x, y, size, shapeId)
  // 2D texture layout: texCoord = (index % width, index / width)
  int nodeIdx = int(a_nodeIndex);
  vec4 nodeData = readNodeData(u_nodeDataTexture, u_nodeDataTextureWidth, nodeIdx);
  vec2 a_anchorPosition = nodeData.xy;
  float a_nodeSize = nodeData.z;

  // Normalized edge distance from the shared frame texture (the frame-pass ran
  // the SDF search once; the label just reads the result).
  float edgeDist = readFrameTexel(u_nodeFrameTexture, u_nodeFrameTextureWidth, nodeIdx).r;

  // Per-node label rotation alignment: 0 = viewport, 1 = label turns with camera.
  float labelRotation = readNodeFlags(u_nodeDataTexture, u_nodeDataTextureWidth, nodeIdx).g;

  // Apply zoom-dependent label size scaling
  // Positional values are in CSS pixels; multiply by u_pixelRatio to convert to
  // physical pixels, which is what the NDC conversion (/ u_resolution) expects.
  float zoomScale = u_zoomLabelSizeRatio;
  float margin = a_margin * zoomScale * u_pixelRatio;
  vec2 charOffset = a_charOffset * zoomScale * u_pixelRatio;
  vec2 charSize = a_charSize * zoomScale * u_pixelRatio;
  float labelWidth = a_labelWidth * zoomScale * u_pixelRatio;
  float labelHeight = a_labelHeight * zoomScale;

  // Font scale: ratio of CSS label size to the base atlas font size.
  // Divided by u_pixelRatio because the atlas is generated at ATLAS_FONT_SIZE * pixelRatio,
  // which cancels out the u_pixelRatio in the fragment shader's gamma formula and keeps
  // the anti-aliasing band width consistent across pixel densities.
  v_fontScale = a_labelHeight * zoomScale / (ATLAS_FONT_SIZE * u_pixelRatio);

  // -------------------------------------------------------------------------
  // Step 1: Transform node position to clip space
  // -------------------------------------------------------------------------
  vec3 anchorClip = u_matrix * vec3(a_anchorPosition, 1.0);

  // -------------------------------------------------------------------------
  // Step 2: Convert node size to screen pixels
  // -------------------------------------------------------------------------
  float matrixScaleX = length(vec2(u_matrix[0][0], u_matrix[1][0]));
  float nodeRadiusGraphSpace = a_nodeSize * u_correctionRatio / u_sizeRatio * 2.0;
  float nodeRadiusNDC = nodeRadiusGraphSpace * matrixScaleX;
  float nodeRadiusPixels = nodeRadiusNDC * u_resolution.x / 2.0;

`).concat(n,`

  // -------------------------------------------------------------------------
  // Step 4: Calculate final vertex position
  // -------------------------------------------------------------------------
  vec2 cornerOffset = (a_quadCorner + 1.0) * 0.5;
  vec2 charPixelPos = positionOffset + charOffset + cornerOffset * charSize;

  // Apply text alignment based on position mode
  float verticalCenter = a_verticalCenter * zoomScale * u_pixelRatio;
  float textHeight = a_textHeight * zoomScale * u_pixelRatio;
  float baselineToDescent = textHeight / 2.0 - verticalCenter;
  float baselineToAscent = textHeight / 2.0 + verticalCenter;

  if (a_positionMode < 0.5) {
    // Right: vertically center
    charPixelPos.y += verticalCenter;
  } else if (a_positionMode < 1.5) {
    // Left: right-align and vertically center
    charPixelPos.x -= labelWidth;
    charPixelPos.y += verticalCenter;
  } else if (a_positionMode < 2.5) {
    // Above: center horizontally, bottom of text at anchor
    charPixelPos.x -= labelWidth * 0.5;
    charPixelPos.y -= baselineToDescent;
  } else if (a_positionMode < 3.5) {
    // Below: center horizontally, top of text at anchor
    charPixelPos.x -= labelWidth * 0.5;
    charPixelPos.y += baselineToAscent;
  } else {
    // Over: center both
    charPixelPos.x -= labelWidth * 0.5;
    charPixelPos.y += verticalCenter;
  }

  // Apply label angle rotation. Graph-aligned labels add the camera angle so the
  // whole label orbits the node in lockstep with the frame-pass edge distance.
  float labelAngle = a_labelAngle - labelRotation * u_cameraAngle;
  float la_c = cos(labelAngle);
  float la_s = sin(labelAngle);
  mat2 labelRotMat = mat2(la_c, -la_s, la_s, la_c);
  charPixelPos = labelRotMat * charPixelPos;

  // Snap node center to pixel grid so label/backdrop/attachment move as a unit
  vec2 nodeScreen = vec2(
    (anchorClip.x + 1.0) * u_resolution.x,
    (1.0 - anchorClip.y) * u_resolution.y
  ) * 0.5;
  charPixelPos += (round(nodeScreen) - nodeScreen) * u_labelPixelSnapping;

  // Convert to NDC (flip Y: screen Y-down -> clip Y-up)
  vec2 ndcOffset = vec2(charPixelPos.x, -charPixelPos.y) * 2.0 / u_resolution;
  gl_Position = vec4(anchorClip.xy + ndcOffset, 0.0, 1.0);

  // -------------------------------------------------------------------------
  // Step 5: Texture coordinates
  // -------------------------------------------------------------------------
  v_texCoord = vec3((a_texCoords.xy + cornerOffset * a_texCoords.zw) / u_atlasSize, a_atlasLayer);

  // -------------------------------------------------------------------------
  // Step 6: Pass color
  // -------------------------------------------------------------------------
  v_color = a_color;
  v_color.a *= bias;
}
`);return a}function $i(){var n=`#version 300 es
precision highp float;

in vec3 v_texCoord;
in vec4 v_color;
in float v_fontScale;

uniform mediump sampler2DArray u_atlas;
uniform float u_gamma;
uniform float u_sdfBuffer;
uniform float u_pixelRatio;

// Fragment output (single target - picking handled via separate pass)
out vec4 fragColor;

void main() {
  #ifdef PICKING_MODE
    // Labels are not pickable - discard all fragments in picking mode
    fragColor = vec4(0.0);
    discard;
  #else
    // Sample SDF value from atlas (high = inside glyph, low = outside)
    float sdfValue = texture(u_atlas, v_texCoord).a;

    // Edge threshold: 1.0 - cutoff = 0.75 for default cutoff=0.25
    // This is where the glyph edge is located in the SDF
    float edgeThreshold = 1.0 - u_sdfBuffer;

    // Gamma controls the anti-aliasing band width.
    // Scale inversely with font scale so small labels get a wider AA band
    // (smoother) and large labels get a tighter band (sharper).
    float gamma = u_gamma / (u_pixelRatio * v_fontScale);

    // Pure gamma-based anti-aliasing using smoothstep
    // The AA band extends from (threshold - gamma) to (threshold + gamma)
    float alpha = smoothstep(edgeThreshold - gamma, edgeThreshold + gamma, sdfValue);

    // Premultiplied alpha output for correct blending
    float finalAlpha = v_color.a * alpha;
    fragColor = vec4(v_color.rgb * finalAlpha, finalAlpha);
  #endif
}
`;return n}function Vi(){return["u_matrix","u_sizeRatio","u_correctionRatio","u_cameraAngle","u_resolution","u_atlasSize","u_atlas","u_gamma","u_sdfBuffer","u_pixelRatio","u_nodeDataTexture","u_nodeDataTextureWidth","u_minNodeSize","u_nodeFrameTexture","u_nodeFrameTextureWidth","u_zoomLabelSizeRatio","u_labelPixelSnapping"]}function ji(){return{vertexShader:Hi(),fragmentShader:$i(),uniforms:Vi()}}function Xi(n,a,t,e){var r,i,o=e.label,s=o===void 0?{}:o,l=(r=s.margin)!==null&&r!==void 0?r:at,u=(i=s.zoomToLabelSizeRatioFunction)!==null&&i!==void 0?i:function(){return 1},d=ji(),c=(function(f){function h(v,p,m){var g,b,y,_;if(q(this,h),_=ne(this,h,[v,p,m]),S(_,"atlasTexture",null),S(_,"atlasNeedsUpdate",!1),S(_,"labelGlyphCache",new Map),_.atlasFontSize=De.fontSize*kt(),_.atlasManager=new tt({fontSize:_.atlasFontSize}),_.gamma=.025,_.sdfBuffer=De.cutoff,_.atlasTexture=Wi(v),!_.atlasTexture)throw new Error("NodeLabelProgram: failed to create atlas texture");_.atlasManager.on(tt.ATLAS_UPDATED_EVENT,function(){_.atlasNeedsUpdate=!0});var x={family:((g=s.font)===null||g===void 0?void 0:g.family)||"sans-serif",weight:((b=s.font)===null||b===void 0?void 0:b.weight)||"normal",style:((y=s.font)===null||y===void 0?void 0:y.style)||"normal"};return _.defaultFontKey=_.atlasManager.registerFont(x),_}return ae(h,f),Y(h,[{key:"getDefinition",value:function(){var p=WebGL2RenderingContext,m=p.FLOAT,g=p.UNSIGNED_BYTE,b=p.TRIANGLE_STRIP;return{VERTICES:4,VERTEX_SHADER_SOURCE:d.vertexShader,FRAGMENT_SHADER_SOURCE:d.fragmentShader,METHOD:b,UNIFORMS:d.uniforms,ATTRIBUTES:[{name:"a_nodeIndex",size:1,type:m},{name:"a_charOffset",size:2,type:m},{name:"a_charSize",size:2,type:m},{name:"a_texCoords",size:4,type:m},{name:"a_atlasLayer",size:1,type:m},{name:"a_color",size:4,type:g,normalized:!0},{name:"a_margin",size:1,type:m},{name:"a_positionMode",size:1,type:m},{name:"a_labelWidth",size:1,type:m},{name:"a_labelHeight",size:1,type:m},{name:"a_verticalCenter",size:1,type:m},{name:"a_textHeight",size:1,type:m},{name:"a_labelAngle",size:1,type:m}],CONSTANT_ATTRIBUTES:[{name:"a_quadCorner",size:2,type:m}],CONSTANT_DATA:[[-1,-1],[1,-1],[-1,1],[1,1]]}}},{key:"prepareLabelGlyphs",value:function(p,m){if(m.hidden||!m.text){this.labelGlyphCache.delete(p);return}var g=m.text,b=m.fontKey||this.defaultFontKey;this.atlasManager.ensureGlyphs(g,b);var y=[],_=[],x=0,T=0,R=0,E=M(g),C;try{for(E.s();!(C=E.n()).done;){var D=C.value,P=D.codePointAt(0);if(P===void 0){y.push(void 0),_.push(x);continue}var w=this.atlasManager.getGlyph(P,b);y.push(w),_.push(x),w&&(x+=w.advance,T=Math.max(T,w.bearingY),R=Math.max(R,w.atlasHeight-w.bearingY))}}catch(F){E.e(F)}finally{E.f()}this.labelGlyphCache.set(p,{glyphs:y,xOffsets:_,totalWidth:x,totalHeight:T+R,verticalCenterOffset:(T-R)/2})}},{key:"processCharacter",value:function(p,m,g,b){var y=this.floats,_=this.STRIDE,x=p*_,T=this.labelGlyphCache.get(m.parentKey);if(!T||!T.glyphs[b]){for(var R=0;R<_;R++)y[x+R]=0;return}var E=T.glyphs[b],C=T.xOffsets[b],D=m.size/this.atlasFontSize,P=he(m.color),w=x;y[w++]=m.nodeIndex,y[w++]=(C+E.bearingX)*D,y[w++]=-E.bearingY*D,y[w++]=E.atlasWidth*D,y[w++]=E.atlasHeight*D,y[w++]=E.atlasX,y[w++]=E.atlasY,y[w++]=E.atlasWidth,y[w++]=E.atlasHeight,y[w++]=E.atlasIndex,y[w++]=P,y[w++]=m.margin,y[w++]=nt[m.position],y[w++]=T.totalWidth*D,y[w++]=m.size,y[w++]=T.verticalCenterOffset*D,y[w++]=T.totalHeight*D,y[w++]=m.labelAngle}},{key:"processLabel",value:function(p,m,g){return this.prepareLabelGlyphs(p,g),ie(h,"processLabel",this,3)([p,m,g])}},{key:"updateAtlasTexture",value:function(){if(this.atlasNeedsUpdate){var p=this.atlasManager.getTextures();p.length===0||!this.atlasTexture||(Ui(this.normalProgram.gl,this.atlasTexture,p),this.atlasNeedsUpdate=!1)}}},{key:"setUniforms",value:function(p,m){var g=m.gl,b=m.uniformLocations;g.uniformMatrix3fv(b.u_matrix,!1,p.matrix),g.uniform1f(b.u_sizeRatio,p.sizeRatio),g.uniform1f(b.u_correctionRatio,p.correctionRatio),g.uniform1f(b.u_cameraAngle,p.cameraAngle),g.uniform2f(b.u_resolution,p.width*p.pixelRatio,p.height*p.pixelRatio);var y=Ga(this.atlasManager.getTextures()),_=Z(y,2),x=_[0],T=_[1];g.uniform2f(b.u_atlasSize,x,T),g.activeTexture(g.TEXTURE0),g.bindTexture(g.TEXTURE_2D_ARRAY,this.atlasTexture),g.uniform1i(b.u_atlas,0),b.u_nodeDataTexture!==void 0&&g.uniform1i(b.u_nodeDataTexture,p.nodeDataTextureUnit),b.u_nodeDataTextureWidth!==void 0&&g.uniform1i(b.u_nodeDataTextureWidth,p.nodeDataTextureWidth),b.u_minNodeSize!==void 0&&g.uniform1f(b.u_minNodeSize,p.minNodeSize*p.sizeRatio),g.uniform1i(b.u_nodeFrameTexture,p.nodeFrameTextureUnit),g.uniform1i(b.u_nodeFrameTextureWidth,p.nodeFrameTextureWidth),g.uniform1f(b.u_gamma,this.gamma),g.uniform1f(b.u_sdfBuffer,this.sdfBuffer),g.uniform1f(b.u_pixelRatio,p.pixelRatio),g.uniform1f(b.u_zoomLabelSizeRatio,1/h.zoomToLabelSizeRatioFunction(p.zoomRatio)),g.uniform1f(b.u_labelPixelSnapping,p.labelPixelSnapping)}},{key:"renderProgram",value:function(p,m){this.updateAtlasTexture(),this.atlasManager.hasPendingGlyphs()&&(this.atlasManager.flush(),this.updateAtlasTexture()),ie(h,"renderProgram",this,3)([p,m])}},{key:"registerFont",value:function(p){var m=arguments.length>1&&arguments[1]!==void 0?arguments[1]:"normal",g=arguments.length>2&&arguments[2]!==void 0?arguments[2]:"normal";return this.atlasManager.registerFont({family:p,weight:m,style:g})}},{key:"getAtlasManager",value:function(){return this.atlasManager}},{key:"measureLabel",value:function(p,m,g){var b=g||this.defaultFontKey;this.atlasManager.ensureGlyphs(p,b),this.atlasManager.hasPendingGlyphs()&&this.atlasManager.flush();var y=0,_=0,x=0,T=M(p),R;try{for(T.s();!(R=T.n()).done;){var E=R.value,C=E.codePointAt(0);if(C!==void 0){var D=this.atlasManager.getGlyph(C,b);D&&(y+=D.advance,_=Math.max(_,D.bearingY),x=Math.max(x,D.atlasHeight-D.bearingY))}}}catch(w){T.e(w)}finally{T.f()}var P=m/this.atlasFontSize;return{width:y*P,height:m,textHeight:(_+x)*P}}},{key:"ensureGlyphsReady",value:function(p,m){var g=m||this.defaultFontKey,b=M(p),y;try{for(b.s();!(y=b.n()).done;){var _=y.value;this.atlasManager.ensureGlyphs(_,g)}}catch(x){b.e(x)}finally{b.f()}this.atlasManager.flush()}},{key:"kill",value:function(){var p=this.normalProgram.gl;this.atlasTexture&&(p.deleteTexture(this.atlasTexture),this.atlasTexture=null),this.atlasManager.destroy(),this.labelGlyphCache.clear(),ie(h,"kill",this,3)([])}}])})(za);return S(c,"labelMargin",l),S(c,"zoomToLabelSizeRatioFunction",u),new c(n,a,t)}var ml=`#version 300 es
precision highp float;

in float v_edgeDist;

// R32F target: only the .r channel is stored.
out vec4 fragColor;

void main() {
  fragColor = vec4(v_edgeDist, 0.0, 0.0, 0.0);
}
`;function bl(n,a,t){var e=Gn(n),r=pt(n).map(function(v){return"uniform ".concat(v.type," ").concat(v.name,";")}).join(`
`),i=wi(n,t),o=i.code,s=i.multiShape,l=mt(n,a),u=Object.keys(l.specs).map(function(v){return"float v_".concat(v,";")}).join(`
`),d=gt(l,{varPrefix:"nodeAttr",baseTexelExpr:"nodeIdx * u_layerAttributeTexelsPerNode",textureWidthUniform:"u_layerAttributeTextureWidth",textureSamplerUniform:"u_layerAttributeTexture"}),c=d.fetchCode,f=d.varyingAssignments,h=`#version 300 es
precision highp float;

uniform float u_cameraAngle;
uniform sampler2D u_nodeDataTexture;
uniform int u_nodeDataTextureWidth;
uniform float u_frameTextureWidth;
uniform float u_frameTextureHeight;
uniform sampler2D u_layerAttributeTexture;
uniform int u_layerAttributeTextureWidth;
uniform int u_layerAttributeTexelsPerNode;
`.concat(r,`

in float a_nodeIndex;     // node-data texture index (also the target frame texel)
in float a_positionMode;  // 0=right 1=left 2=above 3=below 4=over
in float a_labelAngle;    // intrinsic label angle (radians)

out float v_edgeDist;

// Shape attributes (plain globals: this pass is vertex-only)
`).concat(u,`

`).concat(we,`
`).concat($e,`
`).concat(e,`
`).concat(o,`
`).concat(ka,`

void main() {
  int nodeIdx = int(a_nodeIndex);
`).concat(c,`
`).concat(f,`
  `).concat(s?`// Multi-shape: the shape id lives in the node-data texture's .w channel:
  g_shapeId = int(readNodeData(u_nodeDataTexture, u_nodeDataTextureWidth, nodeIdx).w);`:"// Single-shape mode, shape id not needed",`

  // Per-node rotation alignment (0 = viewport, 1 = graph).
  vec4 nodeFlags = readNodeFlags(u_nodeDataTexture, u_nodeDataTextureWidth, nodeIdx);
  float nodeRotation = nodeFlags.r;
  float labelRotation = nodeFlags.g;

  // Effective angle: intrinsic (style-given) plus the camera angle when the label
  // is graph-aligned. The companions place the box at this same angle.
  float effectiveAngle = a_labelAngle - labelRotation * u_cameraAngle;

  // The "over" mode (4) sits on the node center, so it has no edge distance.
  float edgeDist = 0.0;
  if (a_positionMode < 4.0) {
    vec2 screenDir = getLabelDirection(a_positionMode);
    // Rotate by the effective label angle. Inlined rather than via rotate2D()
    // because the shape SDFs (getShapeGLSLForShapes) already define that helper
    // for multi-shape programs, and redefining it would be a GLSL error.
    float ea_c = cos(effectiveAngle);
    float ea_s = sin(effectiveAngle);
    vec2 rotatedScreenDir = mat2(ea_c, -ea_s, ea_s, ea_c) * screenDir;
    // Screen (Y-down) -> SDF (Y-up).
    vec2 sdfDir = vec2(rotatedScreenDir.x, -rotatedScreenDir.y);
    // Counter-rotate into the shape's local frame for graph-aligned nodes, so the
    // boundary is queried against the shape's actual on-screen orientation.
    float nodeCa = -u_cameraAngle * nodeRotation;
    float nc = cos(nodeCa), ns = sin(nodeCa);
    sdfDir = mat2(nc, -ns, ns, nc) * sdfDir;
    edgeDist = findEdgeDistance(sdfDir, 1.0);
  }
  v_edgeDist = edgeDist;

  // Scatter to this node's texel center in the frame texture.
  float x = mod(a_nodeIndex, u_frameTextureWidth);
  float y = floor(a_nodeIndex / u_frameTextureWidth);
  vec2 ndc = (vec2(x, y) + 0.5) / vec2(u_frameTextureWidth, u_frameTextureHeight) * 2.0 - 1.0;
  gl_Position = vec4(ndc, 0.0, 1.0);
  gl_PointSize = 1.0;
}
`);return h}var Ma=(function(){function n(a,t){q(this,n),S(this,"uniformLocations",{});var e=t.shapes,r=t.layers,i=t.shapeGlobalIds;if(e.length===0)throw new Error("NodeLabelFramePass: at least one shape must be provided");this.gl=a,this.shapeUniforms=pt(e),this.hasAttributeData=Object.keys(mt(e,r).offsets).length>0,this.vertexShader=In(a,bl(e,r,i)),this.fragmentShader=Nn(a,ml),this.program=zn(a,[this.vertexShader,this.fragmentShader]);var o=["u_cameraAngle","u_nodeDataTexture","u_nodeDataTextureWidth","u_minNodeSize","u_frameTextureWidth","u_frameTextureHeight","u_layerAttributeTexture","u_layerAttributeTextureWidth","u_layerAttributeTexelsPerNode"].concat(V(this.shapeUniforms.map(function(g){return g.name}))),s=M(o),l;try{for(s.s();!(l=s.n()).done;){var u=l.value;this.uniformLocations[u]=a.getUniformLocation(this.program,u)}}catch(g){s.e(g)}finally{s.f()}var d=n.FLOATS_PER_POINT*4;this.vao=a.createVertexArray(),this.buffer=a.createBuffer(),a.bindVertexArray(this.vao),a.bindBuffer(a.ARRAY_BUFFER,this.buffer);var c=M([["a_nodeIndex",0],["a_positionMode",4],["a_labelAngle",8]]),f;try{for(c.s();!(f=c.n()).done;){var h=Z(f.value,2),v=h[0],p=h[1],m=a.getAttribLocation(this.program,v);m>=0&&(a.enableVertexAttribArray(m),a.vertexAttribPointer(m,1,a.FLOAT,!1,d,p))}}catch(g){c.e(g)}finally{c.f()}a.bindVertexArray(null)}return Y(n,[{key:"run",value:function(t,e,r,i,o){if(e!==0){var s=this.gl;s.useProgram(this.program),s.bindVertexArray(this.vao),s.bindBuffer(s.ARRAY_BUFFER,this.buffer),s.bufferData(s.ARRAY_BUFFER,t.subarray(0,e*n.FLOATS_PER_POINT),s.DYNAMIC_DRAW);var l=this.uniformLocations;s.uniform1f(l.u_cameraAngle,i.cameraAngle),s.uniform1i(l.u_nodeDataTexture,i.nodeDataTextureUnit),s.uniform1i(l.u_nodeDataTextureWidth,i.nodeDataTextureWidth),s.uniform1f(l.u_minNodeSize,i.minNodeSize*i.sizeRatio),s.uniform1f(l.u_frameTextureWidth,r.getTextureWidth()),s.uniform1f(l.u_frameTextureHeight,r.getTextureHeight()),this.hasAttributeData&&o&&(o.bind(Ue),l.u_layerAttributeTexture&&s.uniform1i(l.u_layerAttributeTexture,Ue),l.u_layerAttributeTextureWidth&&s.uniform1i(l.u_layerAttributeTextureWidth,o.getTextureWidth()),l.u_layerAttributeTexelsPerNode&&s.uniform1i(l.u_layerAttributeTexelsPerNode,o.getTexelsPerItem()));var u=M(this.shapeUniforms),d;try{for(u.s();!(d=u.n()).done;){var c=d.value;Na(s,this.uniformLocations[c.name],c)}}catch(f){u.e(f)}finally{u.f()}r.bindAsRenderTarget(),s.disable(s.BLEND),s.disable(s.DEPTH_TEST),s.drawArrays(s.POINTS,0,e),s.bindFramebuffer(s.FRAMEBUFFER,null),s.bindVertexArray(null)}}},{key:"kill",value:function(){var t=this.gl;t.deleteProgram(this.program),t.deleteShader(this.vertexShader),t.deleteShader(this.fragmentShader),t.deleteBuffer(this.buffer),t.deleteVertexArray(this.vao)}}])})();S(Ma,"FLOATS_PER_POINT",3);function Oa(n,a,t,e,r){var i,o=e.label,s=o===void 0?{}:o,l=e.shapes;if(l.length===0)throw new Error("createNodeProgram: at least one shape must be provided in 'shapes'");var u={},d=[],c;l.forEach(function(R,E){var C=mi(R);E===0&&(c=C),u[R.name]=E,d[E]=vt(C)});var f=V(e.layers),h=La({shapes:l,layers:f,shapeGlobalIds:l.length>1?d:void 0,antialias:r}),v=Xi(n,null,t,{label:s}),p=Bi(n,null,t,{shapes:l,layers:f,getAttributeTexture:function(){return T.getAttributeTexture()},label:s,shapeGlobalIds:l.length>1?d:void 0}),m=fl(n,a,t,{label:s}),g=e.labelAttachments&&Object.keys(e.labelAttachments).length>0?dl(n,null,t,{label:s}):null,b=new Ma(n,{shapes:l,layers:f,shapeGlobalIds:l.length>1?d:void 0}),y=Hn(l,f),_=me(y),x=(i=(function(R){function E(C,D,P){var w;q(this,E),w=ne(this,E,[C,D,P]),S(w,"layerLifecycles",new Map),S(w,"layersNeedingRegeneration",new Set),S(w,"attrDescriptors",[]),w._pickingBuffer=D;var F=x.layerTextures.get(C);F||(F=new Bn(C,_),x.layerTextures.set(C,F)),w.layerAttributeTexture=F;var A=x.textureRefCounts.get(C)||0;x.textureRefCounts.set(C,A+1),w.packedAttributeData=new Float32Array(_.floatsPerItem),f.forEach(function(I,k){if(I.lifecycle){var N={gl:C,renderer:{refresh:function(){return P.refresh()}},getUniformLocation:function(U){return C.getUniformLocation(w.normalProgram.program,U)},requestShaderRegeneration:function(){w.layersNeedingRegeneration.add(k)},requestRefresh:function(){P.refresh()}},z=I.lifecycle(N);w.layerLifecycles.set(k,z)}}),w.layerLifecycles.forEach(function(I){var k;(k=I.init)===null||k===void 0||k.call(I)});var L=new Map;return w.layerLifecycles.forEach(function(I,k){I.getAttributeData&&L.set(k,I)}),w.attrDescriptors=Wn(y,_,L),w}return ae(E,R),Y(E,[{key:"getDefinition",value:function(){var D=WebGL2RenderingContext,P=D.FLOAT,w=D.TRIANGLE_STRIP;return{VERTICES:4,VERTEX_SHADER_SOURCE:h.vertexShader,FRAGMENT_SHADER_SOURCE:h.fragmentShader,METHOD:w,UNIFORMS:h.uniforms,ATTRIBUTES:h.attributes,CONSTANT_ATTRIBUTES:[{name:"a_quadCorner",size:2,type:P}],CONSTANT_DATA:[[-1,-1],[1,-1],[-1,1],[1,1]]}}},{key:"maybeRegenerateShaders",value:function(){var D=this;if(this.layersNeedingRegeneration.size!==0){f=f.map(function(k,N){if(D.layersNeedingRegeneration.has(N)){var z=D.layerLifecycles.get(N);if(z!=null&&z.regenerate){var G=z.regenerate();return O(O({},G),{},{lifecycle:k.lifecycle})}}return k}),this.layersNeedingRegeneration.clear(),h=La({shapes:l,layers:f,shapeGlobalIds:l.length>1?d:void 0,antialias:this.renderer.getSetting("antialiasNodes")});var P=this.normalProgram.gl,w=this.normalProgram,F=w.program,A=w.buffer,L=w.vertexShader,I=w.fragmentShader;P.deleteProgram(F),P.deleteBuffer(A),P.deleteShader(L),P.deleteShader(I),this.normalProgram=this.getProgramInfo("normal",P,h.vertexShader,h.fragmentShader,this._pickingBuffer)}}},{key:"getAttributeTexture",value:function(){return this.layerAttributeTexture}},{key:"uploadLayerTexture",value:function(){this.layerAttributeTexture.upload()}},{key:"process",value:function(D,P,w,F){var A=P*this.STRIDE;if(w.visibility==="hidden"){for(var L=A+this.STRIDE;A<L;A++)this.floats[A]=0;this.floats[P*this.STRIDE]=Li;return}this.processVisibleItem(Ke(D),A,w,F)}},{key:"processVisibleItem",value:function(D,P,w,F){var A,L=this.floats,I=this.ints;if(L[P++]=F,I[P++]=D,L[P++]=(A=w.opacity)!==null&&A!==void 0?A:1,_.floatsPerItem!==0){var k=this.packedAttributeData;Un(this.attrDescriptors,w,k,w.color,this.layerLifecycles,0),this.layerAttributeTexture.updateAllAttributesAtRow(F,k)}}},{key:"setUniforms",value:function(D,P){var w=this,F=P.gl,A=P.uniformLocations;A.u_matrix&&F.uniformMatrix3fv(A.u_matrix,!1,D.matrix),A.u_sizeRatio&&F.uniform1f(A.u_sizeRatio,D.sizeRatio),A.u_correctionRatio&&F.uniform1f(A.u_correctionRatio,D.correctionRatio),A.u_pickingPadding&&F.uniform1f(A.u_pickingPadding,D.nodePickingPadding),A.u_cameraAngle&&F.uniform1f(A.u_cameraAngle,D.cameraAngle),A.u_nodeDataTexture&&F.uniform1i(A.u_nodeDataTexture,D.nodeDataTextureUnit),A.u_nodeDataTextureWidth&&F.uniform1i(A.u_nodeDataTextureWidth,D.nodeDataTextureWidth),A.u_minNodeSize&&F.uniform1f(A.u_minNodeSize,D.minNodeSize*D.sizeRatio),A.u_layerAttributeTexture&&(this.layerAttributeTexture.bind(Ue),F.uniform1i(A.u_layerAttributeTexture,Ue)),A.u_layerAttributeTextureWidth&&F.uniform1i(A.u_layerAttributeTextureWidth,this.layerAttributeTexture.getTextureWidth()),A.u_layerAttributeTexelsPerNode&&F.uniform1i(A.u_layerAttributeTexelsPerNode,this.layerAttributeTexture.getTexelsPerItem()),l.forEach(function(L){L.uniforms.forEach(function(I){w.setTypedUniform(I,P)})}),f.forEach(function(L){L.uniforms.forEach(function(I){w.setTypedUniform(I,P)})})}},{key:"render",value:function(D,P,w){this.maybeRegenerateShaders(),ie(E,"render",this,3)([D,P,w])}},{key:"renderProgram",value:function(D,P){var w=P.gl,F=P.program;w.useProgram(F),P===this.normalProgram&&this.layerLifecycles.forEach(function(A){var L;(L=A.beforeRender)===null||L===void 0||L.call(A)}),ie(E,"renderProgram",this,3)([D,P])}},{key:"kill",value:function(){this.layerLifecycles.forEach(function(w){var F;(F=w.kill)===null||F===void 0||F.call(w)}),this.layerLifecycles.clear();var D=this.normalProgram.gl,P=(x.textureRefCounts.get(D)||1)-1;P<=0?(this.layerAttributeTexture.kill(),x.layerTextures.delete(D),x.textureRefCounts.delete(D)):x.textureRefCounts.set(D,P),ie(E,"kill",this,3)([])}}])})(Ve),S(i,"layerTextures",new WeakMap),S(i,"textureRefCounts",new WeakMap),i),T=new x(n,null,t);return{nodeProgram:T,labelProgram:v,backdropProgram:p,labelBackgroundProgram:m,attachmentProgram:g,framePass:b,shapeSlug:c,shapeNameToIndex:l.length>1?u:void 0,shapeGlobalIds:l.length>1?d:void 0}}function bt(n,a,t){return n.apply(a,t)}var He=6;function Wt(n){var a=n.offsets,t=n.specs,e=n.floatsPerItem,r=Object.keys(a);if(r.length===0||e===0)return{uniformDeclarations:"",uniformNames:[],vertexVaryingDeclarations:"",fragmentVaryingDeclarations:"",fetchCode:"",varyingAssignments:""};var i=`
uniform sampler2D u_edgeAttributeTexture;
uniform int u_edgeAttributeTextureWidth;
uniform int u_edgeAttributeTexelsPerEdge;`,o=["u_edgeAttributeTexture","u_edgeAttributeTextureWidth","u_edgeAttributeTexelsPerEdge"],s=r.map(function(h){var v=t[h].size===1?"float":"vec".concat(t[h].size);return"".concat(v," v_").concat(h,";")}),l=s.map(function(h){return"out ".concat(h)}).join(`
`),u=s.map(function(h){return"in ".concat(h)}).join(`
`),d=gt(n,{varPrefix:"attr",baseTexelExpr:"edgeIdx * u_edgeAttributeTexelsPerEdge",textureWidthUniform:"u_edgeAttributeTextureWidth",textureSamplerUniform:"u_edgeAttributeTexture"}),c=d.fetchCode,f=d.varyingAssignments;return{uniformDeclarations:i,uniformNames:o,vertexVaryingDeclarations:l,fragmentVaryingDeclarations:u,fetchCode:c,varyingAssignments:f}}function yl(n){return`
float findSourceClampT_`.concat(n,`(vec2 source, float sourceSize, int sourceShapeId, float sourceRotateAlign, vec2 target, float margin) {
  float lo = 0.0, hi = 0.5;
  float nodeExtent = sourceSize * u_correctionRatio / u_sizeRatio * 2.0;
  float effectiveSize = 1.0 - u_correctionRatio / nodeExtent;

  // Counter-rotate the query point so viewport-aligned nodes (rotateAlign=0) are
  // clamped against their on-screen orientation; graph-aligned nodes skip it.
  float ca = u_cameraAngle * (1.0 - sourceRotateAlign);
  float rc = cos(ca), rs = sin(ca);
  mat2 rot = mat2(rc, -rs, rs, rc);

  for (int i = 0; i < 12; i++) {
    float mid = (lo + hi) * 0.5;
    vec2 pos = path_`).concat(n,`_position(mid, source, target);
    vec2 localPos = rot * ((pos - source) / nodeExtent);
    float sdf = querySDF(sourceShapeId, localPos, effectiveSize);
    if (sdf < 0.0) lo = mid;
    else hi = mid;
  }

  float pathLen = path_`).concat(n,`_length(source, target);
  float marginT = (margin * u_correctionRatio / u_sizeRatio) / pathLen;
  return (lo + hi) * 0.5 + marginT;
}
`)}function xl(n){return`
float findTargetClampT_`.concat(n,`(vec2 source, vec2 target, float targetSize, int targetShapeId, float targetRotateAlign, float margin) {
  float lo = 0.5, hi = 1.0;
  float nodeExtent = targetSize * u_correctionRatio / u_sizeRatio * 2.0;
  float effectiveSize = 1.0 - u_correctionRatio / nodeExtent;

  // See findSourceClampT_ for the rotation rationale.
  float ca = u_cameraAngle * (1.0 - targetRotateAlign);
  float rc = cos(ca), rs = sin(ca);
  mat2 rot = mat2(rc, -rs, rs, rc);

  for (int i = 0; i < 12; i++) {
    float mid = (lo + hi) * 0.5;
    vec2 pos = path_`).concat(n,`_position(mid, source, target);
    vec2 localPos = rot * ((pos - target) / nodeExtent);
    float sdf = querySDF(targetShapeId, localPos, effectiveSize);
    if (sdf < 0.0) hi = mid;
    else lo = mid;
  }

  float pathLen = path_`).concat(n,`_length(source, target);
  float marginT = (margin * u_correctionRatio / u_sizeRatio) / pathLen;
  return (lo + hi) * 0.5 - marginT;
}
`)}function qi(n){return`
// Auto-generated numerical tangent (from position via finite differences)
vec2 path_`.concat(n,`_tangent(float t, vec2 source, vec2 target) {
  float epsilon = 0.001;
  float t1 = max(0.0, t - epsilon);
  float t2 = min(1.0, t + epsilon);
  vec2 p1 = path_`).concat(n,`_position(t1, source, target);
  vec2 p2 = path_`).concat(n,`_position(t2, source, target);
  return normalize(p2 - p1);
}

// Auto-generated normal (perpendicular to tangent)
vec2 path_`).concat(n,`_normal(float t, vec2 source, vec2 target) {
  vec2 tangent = path_`).concat(n,`_tangent(t, source, target);
  return vec2(-tangent.y, tangent.x);
}
`)}function _l(n){return`
// Auto-generated path length (samples position 16 times)
float path_`.concat(n,`_length(vec2 source, vec2 target) {
  float len = 0.0;
  vec2 prev = path_`).concat(n,`_position(0.0, source, target);
  for (int i = 1; i <= 16; i++) {
    float t = float(i) / 16.0;
    vec2 curr = path_`).concat(n,`_position(t, source, target);
    len += length(curr - prev);
    prev = curr;
  }
  return len;
}
`)}function Tl(n){return`
// Auto-generated closest_t (coarse sample + ternary search)
float path_`.concat(n,`_closest_t(vec2 p, vec2 source, vec2 target) {
  // Coarse search: find best among 10 samples
  float bestT = 0.0;
  float bestDist = 1e10;
  for (int i = 0; i <= 10; i++) {
    float t = float(i) / 10.0;
    vec2 pos = path_`).concat(n,`_position(t, source, target);
    float d = length(p - pos);
    if (d < bestDist) {
      bestDist = d;
      bestT = t;
    }
  }

  // Refine with ternary search
  float lo = max(0.0, bestT - 0.1);
  float hi = min(1.0, bestT + 0.1);
  for (int i = 0; i < 10; i++) {
    float mid1 = lo + (hi - lo) / 3.0;
    float mid2 = hi - (hi - lo) / 3.0;
    float d1 = length(p - path_`).concat(n,`_position(mid1, source, target));
    float d2 = length(p - path_`).concat(n,`_position(mid2, source, target));
    if (d1 < d2) {
      hi = mid2;
    } else {
      lo = mid1;
    }
  }
  return (lo + hi) * 0.5;
}
`)}function Sl(n){return`
// Auto-generated signed distance (via closest_t + normal)
float path_`.concat(n,`_distance(vec2 p, vec2 source, vec2 target) {
  float closestT = path_`).concat(n,`_closest_t(p, source, target);
  vec2 closest = path_`).concat(n,`_position(closestT, source, target);
  vec2 diff = p - closest;
  float dist = length(diff);
  if (dist < 0.0001) return 0.0;

  // Get normal at closest point
  vec2 normal = path_`).concat(n,`_normal(closestT, source, target);
  return dist * sign(dot(diff, normal));
}
`)}function El(n){return`
// Auto-generated t_at_distance (binary search)
float path_`.concat(n,`_t_at_distance(float targetDist, vec2 source, vec2 target) {
  if (targetDist <= 0.0) return 0.0;

  float totalLen = path_`).concat(n,`_length(source, target);
  if (targetDist >= totalLen) return 1.0;

  // Binary search for t
  float lo = 0.0, hi = 1.0;
  for (int i = 0; i < 12; i++) {
    float mid = (lo + hi) * 0.5;

    // Compute arc length from 0 to mid
    float arcLen = 0.0;
    vec2 prev = path_`).concat(n,`_position(0.0, source, target);
    for (int j = 1; j <= 8; j++) {
      float t = mid * float(j) / 8.0;
      vec2 curr = path_`).concat(n,`_position(t, source, target);
      arcLen += length(curr - prev);
      prev = curr;
    }

    if (arcLen < targetDist) {
      lo = mid;
    } else {
      hi = mid;
    }
  }
  return (lo + hi) * 0.5;
}
`)}function Ln(n,a){var t=new RegExp("\\b(float|vec[234]|void|int|bool)\\s+".concat(a,"\\s*\\("));return t.test(n)}function Yi(n,a){var t=[];return Ln(a,"path_".concat(n,"_length"))||t.push(_l(n)),Ln(a,"path_".concat(n,"_closest_t"))||t.push(Tl(n)),Ln(a,"path_".concat(n,"_distance"))||t.push(Sl(n)),Ln(a,"path_".concat(n,"_t_at_distance"))||t.push(El(n)),t.length>0?`
// ============================================================================
// Auto-generated fallback functions (path only provided position)
// ============================================================================
`.concat(t.join(`
`)):""}function Ki(n){var a,t,e,r=n.paths,i=n.layers,o=(a=n.extremities)!==null&&a!==void 0?a:[];if(r.length===0)throw new Error("At least one path is required in 'paths'");if(i.length===0)throw new Error("At least one layer is required in 'layers'");var s=(t=n.defaultHead)!==null&&t!==void 0?t:"none",l=(e=n.defaultTail)!==null&&e!==void 0?e:"none";return{paths:r,extremities:o,layers:i,path:r[0],layer:i[0],defaultHead:s,defaultTail:l}}var Zi=WebGL2RenderingContext,Gt=Zi.FLOAT,ci=Zi.UNSIGNED_BYTE;function Al(n,a,t){var e=new Set(["u_matrix","u_sizeRatio","u_correctionRatio","u_zoomRatio","u_pixelRatio","u_cameraAngle","u_minEdgeThickness","u_pickingPadding","u_nodeDataTexture","u_nodeDataTextureWidth","u_minNodeSize","u_edgeDataTexture","u_edgeDataTextureWidth","u_edgeFrameTexture","u_edgeFrameTextureWidth","u_edgeAttributeTexture","u_edgeAttributeTextureWidth","u_edgeAttributeTexelsPerEdge"]),r=new Set(e);return n.forEach(function(i){return i.uniforms.forEach(function(o){return r.add(o.name)})}),a.forEach(function(i){return i.uniforms.forEach(function(o){return r.add(o.name)})}),t.forEach(function(i){return i.uniforms.forEach(function(o){return r.add(o.name)})}),Array.from(r)}function Ba(n){var a=new Set,t=[],e=M(n),r;try{for(e.s();!(r=e.n()).done;){var i=r.value;a.has(i.name)||(a.add(i.name),t.push("// Path: ".concat(i.name)),t.push(i.glsl),t.push(qi(i.name)),t.push(Yi(i.name,i.glsl)))}}catch(o){e.e(o)}finally{e.f()}return t.join(`

`)}function Rl(n){var a=[],t=M(n),e;try{for(t.s();!(e=t.n()).done;){var r=e.value;a.push("// Extremity: ".concat(r.name)),a.push(r.glsl)}}catch(i){t.e(i)}finally{t.f()}return a.join(`

`)}var Dl=[{queryName:"queryPathPosition",pathFunc:"position",returnType:"vec2",params:"float t, vec2 source, vec2 target",args:"t, source, target"},{queryName:"queryPathTangent",pathFunc:"tangent",returnType:"vec2",params:"float t, vec2 source, vec2 target",args:"t, source, target"},{queryName:"queryPathNormal",pathFunc:"normal",returnType:"vec2",params:"float t, vec2 source, vec2 target",args:"t, source, target"},{queryName:"queryPathLength",pathFunc:"length",returnType:"float",params:"vec2 source, vec2 target",args:"source, target"},{queryName:"queryPathClosestT",pathFunc:"closest_t",returnType:"float",params:"vec2 p, vec2 source, vec2 target",args:"p, source, target"}];function wl(n,a){var t=a.queryName,e=a.pathFunc,r=a.returnType,i=a.params,o=a.args;if(n.length===1)return"".concat(r," ").concat(t,"(int pathId, ").concat(i,`) {
  return path_`).concat(n[0].name,"_").concat(e,"(").concat(o,`);
}`);var s=n.map(function(l,u){return"    case ".concat(u,": return path_").concat(l.name,"_").concat(e,"(").concat(o,");")}).join(`
`);return"".concat(r," ").concat(t,"(int pathId, ").concat(i,`) {
  switch (pathId) {
`).concat(s,`
    default: return path_`).concat(n[0].name,"_").concat(e,"(").concat(o,`);
  }
}`)}function Wa(n){return Dl.map(function(a){return wl(n,a)}).join(`

`)}function Ll(n){if(n.length===1)return`float queryExtremitySDF(int extremityId, vec2 uv, float lengthRatio, float widthRatio) {
  return extremity_`.concat(n[0].name,`(uv, lengthRatio, widthRatio);
}`);var a=n.map(function(t,e){return"    case ".concat(e,": return extremity_").concat(t.name,"(uv, lengthRatio, widthRatio);")}).join(`
`);return`float queryExtremitySDF(int extremityId, vec2 uv, float lengthRatio, float widthRatio) {
  switch (extremityId) {
`.concat(a,`
    default: return extremity_`).concat(n[0].name,`(uv, lengthRatio, widthRatio);
  }
}`)}function Cl(n){var a=[],t=M(n),e;try{for(t.s();!(e=t.n()).done;){var r=e.value;a.push(yl(r.name)),a.push(xl(r.name))}}catch(s){t.e(s)}finally{t.f()}if(n.length===1)a.push(`
float queryFindSourceClampT(int pathId, vec2 source, float sourceSize, int sourceShapeId, float sourceRotateAlign, vec2 target, float margin) {
  return findSourceClampT_`.concat(n[0].name,`(source, sourceSize, sourceShapeId, sourceRotateAlign, target, margin);
}

float queryFindTargetClampT(int pathId, vec2 source, vec2 target, float targetSize, int targetShapeId, float targetRotateAlign, float margin) {
  return findTargetClampT_`).concat(n[0].name,`(source, target, targetSize, targetShapeId, targetRotateAlign, margin);
}`));else{var i=n.map(function(s,l){return"    case ".concat(l,": return findSourceClampT_").concat(s.name,"(source, sourceSize, sourceShapeId, sourceRotateAlign, target, margin);")}).join(`
`),o=n.map(function(s,l){return"    case ".concat(l,": return findTargetClampT_").concat(s.name,"(source, target, targetSize, targetShapeId, targetRotateAlign, margin);")}).join(`
`);a.push(`
float queryFindSourceClampT(int pathId, vec2 source, float sourceSize, int sourceShapeId, float sourceRotateAlign, vec2 target, float margin) {
  switch (pathId) {
`.concat(i,`
    default: return findSourceClampT_`).concat(n[0].name,`(source, sourceSize, sourceShapeId, sourceRotateAlign, target, margin);
  }
}

float queryFindTargetClampT(int pathId, vec2 source, vec2 target, float targetSize, int targetShapeId, float targetRotateAlign, float margin) {
  switch (pathId) {
`).concat(o,`
    default: return findTargetClampT_`).concat(n[0].name,`(source, target, targetSize, targetShapeId, targetRotateAlign, margin);
  }
}`))}return a.join(`

`)}function Pl(n,a,t,e,r){var i=me([].concat(V(n),V(t))),o=Wt(i),s=mt(e,r),l=Object.keys(s.offsets),u=function(R){var E=s.specs[R].size;return E===1?"float":"vec".concat(E)},d=l.map(function(T){return"".concat(u(T)," v_source_").concat(T,`;
`).concat(u(T)," v_target_").concat(T,";")}).join(`
`),c=gt(s,{varPrefix:"srcNodeAttr",baseTexelExpr:"srcIdx * u_layerAttributeTexelsPerNode",textureWidthUniform:"u_layerAttributeTextureWidth",textureSamplerUniform:"u_layerAttributeTexture",outputPrefix:"v_source_"}),f=gt(s,{varPrefix:"tgtNodeAttr",baseTexelExpr:"tgtIdx * u_layerAttributeTexelsPerNode",textureWidthUniform:"u_layerAttributeTextureWidth",textureSamplerUniform:"u_layerAttributeTexture",outputPrefix:"v_target_"}),h=l.map(function(T){return"".concat(u(T)," g_").concat(T,";")}).join(`
`),v=l.map(function(T){return"  g_".concat(T," = v_source_").concat(T,";")}).join(`
`),p=l.map(function(T){return"  g_".concat(T," = v_target_").concat(T,";")}).join(`
`),m=new Set,g=[],b=function(R){m.has(R.name)||(m.add(R.name),g.push("uniform ".concat(R.type," ").concat(R.name,";")))};n.forEach(function(T){return T.uniforms.forEach(b)}),a.forEach(function(T){return T.uniforms.forEach(b)});var y=a.map(function(T){return J(T.widthFactor)}).join(", "),_=bt(Math.max,Math,V(n.map(function(T){return T.minBodyLengthRatio||0}))),x=`#version 300 es

// Node and edge data textures
uniform sampler2D u_nodeDataTexture;
uniform int u_nodeDataTextureWidth;
uniform sampler2D u_edgeDataTexture;
uniform int u_edgeDataTextureWidth;

// Edge attribute texture (for path-specific attributes like curvature)
`.concat(o.uniformDeclarations,`

// Node attribute texture (for node shape attributes)
uniform sampler2D u_layerAttributeTexture;
uniform int u_layerAttributeTextureWidth;
uniform int u_layerAttributeTexelsPerNode;

// Render params needed for clamping
uniform float u_sizeRatio;
uniform float u_correctionRatio;
uniform float u_cameraAngle;
uniform float u_minEdgeThickness;

// Edge-frame texture dimensions, for scattering each point to its texel
uniform float u_frameTextureWidth;
uniform float u_frameTextureHeight;

// Custom path/extremity uniforms
`).concat(g.join(`
`),`

// Path attribute varyings \u2014 assigned so path functions can read them as globals
`).concat(o.vertexVaryingDeclarations,`

// Node size varyings \u2014 read by path functions like loop
out float v_sourceNodeSize;
out float v_targetNodeSize;

// Node shape attributes per endpoint, and the ones querySDF reads
`).concat(d,`
`).concat(h,`

// Scattered output written to the edge-frame texel: [tStart, tEnd, straightenFactor, pathLength]
out vec4 v_clamp;

// Extremity width factor array (needed for extremityScale computation)
const float EXTREMITY_WIDTH_FACTORS[`).concat(a.length,"] = float[](").concat(y,`);

// Node-data fetch helpers (geometry texel + rotation-flags texel)
`).concat(we,`
`).concat($e,`

// Shape SDFs for node boundary clamping
`).concat(yi(),`
`).concat(xi(new Set(l)),`

// Path functions
`).concat(Ba(n),`
`).concat(Wa(n),`
`).concat(Cl(n),`

void main() {
  // One point per edge-data row; the row index is the edge-frame texel target.
  int edgeIdx = gl_VertexID;
  int texel0Idx = edgeIdx * 2;
  int texel1Idx = edgeIdx * 2 + 1;
  ivec2 edgeTexCoord0 = ivec2(texel0Idx % u_edgeDataTextureWidth, texel0Idx / u_edgeDataTextureWidth);
  ivec2 edgeTexCoord1 = ivec2(texel1Idx % u_edgeDataTextureWidth, texel1Idx / u_edgeDataTextureWidth);
  vec4 edgeData0 = texelFetch(u_edgeDataTexture, edgeTexCoord0, 0);
  vec4 edgeData1 = texelFetch(u_edgeDataTexture, edgeTexCoord1, 0);

  int srcIdx = int(edgeData0.x);
  int tgtIdx = int(edgeData0.y);
  float a_thickness = edgeData0.z;
  float a_headLengthRatio = edgeData1.x;
  float a_tailLengthRatio = edgeData1.y;
  int pathId = int(edgeData1.z);
  int extremityPacked = int(edgeData1.w);
  int headId = extremityPacked >> 4;
  int tailId = extremityPacked & 15;

  // Fetch path/layer attributes and assign to path-function globals
`).concat(o.fetchCode,`
`).concat(o.varyingAssignments,`

  // Fetch node shape attributes for both endpoints
`).concat(c.fetchCode,`
`).concat(c.varyingAssignments,`
`).concat(f.fetchCode,`
`).concat(f.varyingAssignments,`

  // Fetch node geometry (texel 0) and rotation flags (texel 1).
  vec4 srcNodeData = readNodeData(u_nodeDataTexture, u_nodeDataTextureWidth, srcIdx);
  vec4 tgtNodeData = readNodeData(u_nodeDataTexture, u_nodeDataTextureWidth, tgtIdx);

  vec2 a_source = srcNodeData.xy;
  vec2 a_target = tgtNodeData.xy;
  float a_sourceSize = srcNodeData.z;
  float a_targetSize = tgtNodeData.z;
  float a_sourceShapeId = srcNodeData.w;
  float a_targetShapeId = tgtNodeData.w;
  // Per-node rotation alignment (0 = viewport, 1 = graph), for boundary clamping.
  float a_sourceRotateAlign = readNodeFlags(u_nodeDataTexture, u_nodeDataTextureWidth, srcIdx).r;
  float a_targetRotateAlign = readNodeFlags(u_nodeDataTexture, u_nodeDataTextureWidth, tgtIdx).r;

  v_sourceNodeSize = a_sourceSize;
  v_targetNodeSize = a_targetSize;

  float headLengthRatio = a_headLengthRatio;
  float tailLengthRatio = a_tailLengthRatio;
  float headWidthFactor = EXTREMITY_WIDTH_FACTORS[headId];
  float tailWidthFactor = EXTREMITY_WIDTH_FACTORS[tailId];
  float minBodyLengthRatio = `).concat(J(_),`;

  // Thickness in WebGL units (needed to compute clamping margin and extremity lengths)
  float pixelsThickness = max(a_thickness, u_minEdgeThickness * u_sizeRatio);
  float webGLThickness = pixelsThickness * u_correctionRatio / u_sizeRatio;

  // SDF clamping: find where the edge body meets the node boundaries. Always
  // searched (ungated) so labels get a true boundary clamp; the body re-applies
  // its extremity gating in-shader.
`).concat(v,`
  float tStart = queryFindSourceClampT(pathId, a_source, a_sourceSize, int(a_sourceShapeId), a_sourceRotateAlign, a_target, 0.0);
`).concat(p,`
  float tEnd = queryFindTargetClampT(pathId, a_source, a_target, a_targetSize, int(a_targetShapeId), a_targetRotateAlign, 0.0);

  // straightenFactor (frame .z) is consumed only by the body, which runs to the
  // node center when an extremity is absent. Derive the straightening math from
  // these gated clamps \u2014 not the ungated boundary ones above \u2014 so it matches the
  // geometry it drives. The ungated tStart/tEnd remain what labels read.
  float bodyTStart = tailLengthRatio > 0.0 ? tStart : 0.0;
  float bodyTEnd = headLengthRatio > 0.0 ? tEnd : 1.0;

  // Path length and zone boundaries (needed for straightening check)
  float pathLength = queryPathLength(pathId, a_source, a_target);
  float visibleLength = pathLength * (bodyTEnd - bodyTStart);

  float headLength = headLengthRatio * webGLThickness;
  float tailLength = tailLengthRatio * webGLThickness;
  float minBodyLength = minBodyLengthRatio * webGLThickness;

  float totalNeededLength = headLength + tailLength + minBodyLength;
  float extremityScale = 1.0;
  if (totalNeededLength > visibleLength && totalNeededLength > 0.0001) {
    extremityScale = visibleLength / totalNeededLength;
    headLength *= extremityScale;
    tailLength *= extremityScale;
  }

  float headLengthT = pathLength > 0.0001 ? headLength / pathLength : 0.0;
  float tailLengthT = pathLength > 0.0001 ? tailLength / pathLength : 0.0;

  float tTailEnd = bodyTStart + tailLengthT;
  float tHeadStart = bodyTEnd - headLengthT;
  if (tTailEnd > tHeadStart) {
    float mid = (bodyTStart + bodyTEnd) * 0.5;
    tTailEnd = mid;
    tHeadStart = mid;
  }

  // Straighten factor: blend toward straight line when path twists in extremity zones
  float straightenFactor = 0.0;
  {
    float maxDeviation = 0.0;
    if (tailLengthT > 0.0001) {
      vec2 tailTang = queryPathTangent(pathId, tTailEnd, a_source, a_target);
      vec2 tailChord = queryPathPosition(pathId, bodyTStart, a_source, a_target)
                     - queryPathPosition(pathId, tTailEnd, a_source, a_target);
      float tailChordLen = length(tailChord);
      if (tailChordLen > 0.0001) {
        maxDeviation = max(maxDeviation, 1.0 - dot(-tailTang, tailChord / tailChordLen));
      }
    }
    if (headLengthT > 0.0001) {
      vec2 headTang = queryPathTangent(pathId, tHeadStart, a_source, a_target);
      vec2 headChord = queryPathPosition(pathId, bodyTEnd, a_source, a_target)
                     - queryPathPosition(pathId, tHeadStart, a_source, a_target);
      float headChordLen = length(headChord);
      if (headChordLen > 0.0001) {
        maxDeviation = max(maxDeviation, 1.0 - dot(headTang, headChord / headChordLen));
      }
    }
    straightenFactor = smoothstep(0.035, 0.5, maxDeviation);
  }

  // When straightening, blend the ungated tStart/tEnd (the label-facing clamps)
  // toward straight-line clamp positions.
  if (straightenFactor > 0.001) {
    if (tailLengthRatio > 0.0) {
`).concat(v,`
      float srcExtent = a_sourceSize * u_correctionRatio / u_sizeRatio * 2.0;
      float srcEffective = 1.0 - u_correctionRatio / srcExtent;
      float srcCa = u_cameraAngle * (1.0 - a_sourceRotateAlign);
      mat2 srcRot = mat2(cos(srcCa), -sin(srcCa), sin(srcCa), cos(srcCa));
      float lo = 0.0, hi = 0.5;
      for (int i = 0; i < 12; i++) {
        float mid = (lo + hi) * 0.5;
        vec2 pos = mix(a_source, a_target, mid);
        vec2 localPos = srcRot * ((pos - a_source) / srcExtent);
        float sdf = querySDF(int(a_sourceShapeId), localPos, srcEffective);
        if (sdf < 0.0) lo = mid; else hi = mid;
      }
      tStart = mix(tStart, (lo + hi) * 0.5, straightenFactor);
    }
    if (headLengthRatio > 0.0) {
`).concat(p,`
      float tgtExtent = a_targetSize * u_correctionRatio / u_sizeRatio * 2.0;
      float tgtEffective = 1.0 - u_correctionRatio / tgtExtent;
      float tgtCa = u_cameraAngle * (1.0 - a_targetRotateAlign);
      mat2 tgtRot = mat2(cos(tgtCa), -sin(tgtCa), sin(tgtCa), cos(tgtCa));
      float lo = 0.5, hi = 1.0;
      for (int i = 0; i < 12; i++) {
        float mid = (lo + hi) * 0.5;
        vec2 pos = mix(a_source, a_target, mid);
        vec2 localPos = tgtRot * ((pos - a_target) / tgtExtent);
        float sdf = querySDF(int(a_targetShapeId), localPos, tgtEffective);
        if (sdf < 0.0) hi = mid; else lo = mid;
      }
      tEnd = mix(tEnd, (lo + hi) * 0.5, straightenFactor);
    }
  }

  v_clamp = vec4(tStart, tEnd, straightenFactor, pathLength);

  // Scatter this point to its edge's texel center in the frame texture.
  float x = mod(float(edgeIdx), u_frameTextureWidth);
  float y = floor(float(edgeIdx) / u_frameTextureWidth);
  vec2 ndc = (vec2(x, y) + 0.5) / vec2(u_frameTextureWidth, u_frameTextureHeight) * 2.0 - 1.0;
  gl_Position = vec4(ndc, 0.0, 1.0);
  gl_PointSize = 1.0;
}
`);return x}var Cn=0,hi=1,Pn=2;function Fl(n,a,t){var e=[];t&&(e.push([Cn,0,-1],[Cn,0,1]),e.push([Cn,1,-1],[Cn,1,1]));for(var r=0;r<=n;r++){var i=r/n;e.push([hi,i,-1],[hi,i,1])}return a&&(e.push([Pn,0,-1],[Pn,0,1]),e.push([Pn,1,-1],[Pn,1,1])),{data:e,attributes:[{name:"a_zone",size:1,type:Gt},{name:"a_zoneT",size:1,type:Gt},{name:"a_side",size:1,type:Gt}],verticesPerEdge:e.length}}function kl(n,a,t,e){var r=me([].concat(V(n),V(t))),i=Wt(r),o=new Set(["u_matrix","u_sizeRatio","u_correctionRatio","u_zoomRatio","u_pixelRatio","u_cameraAngle","u_minEdgeThickness","u_pickingPadding","u_nodeDataTexture"]),s=new Set,l=[],u=function(g){!o.has(g.name)&&!s.has(g.name)&&(s.add(g.name),l.push("uniform ".concat(g.type," ").concat(g.name,";")))};n.forEach(function(m){return m.uniforms.forEach(u)}),a.forEach(function(m){return m.uniforms.forEach(u)}),t.forEach(function(m){return m.uniforms.forEach(u)});var d=e.map(function(m){var g=m.size===1?"float":"vec".concat(m.size);return"in ".concat(g," ").concat(m.name,";")}).join(`
`),c=a.map(function(m){return J(m.widthFactor)}).join(", "),f=bt(Math.max,Math,V(n.map(function(m){return m.minBodyLengthRatio||0}))),h=t.some(function(m){return m.needsNodeColors}),v=n.some(function(m){return m.needsNodeSize}),p=`#version 300 es

// Constant attributes (per vertex)
`.concat(d,`

// Per-edge attributes
// Edge data (source/target indices, thickness, extremity ratios, path/extremity IDs)
// is fetched from edge data texture via edge index
in float a_edgeIndex;   // Index into edge data texture
in vec4 a_color;        // Edge color
in vec4 a_id;           // Edge ID for picking
in float a_opacity;     // Edge opacity

// Standard uniforms
uniform mat3 u_matrix;
uniform float u_sizeRatio;
uniform float u_correctionRatio;
uniform float u_zoomRatio;
uniform float u_pixelRatio;
uniform float u_cameraAngle;
uniform float u_minEdgeThickness;
#ifdef PICKING_MODE
uniform float u_pickingPadding;
#endif
uniform sampler2D u_nodeDataTexture;
uniform int u_nodeDataTextureWidth;
uniform sampler2D u_edgeDataTexture;
uniform int u_edgeDataTextureWidth;
uniform sampler2D u_edgeFrameTexture;
uniform int u_edgeFrameTextureWidth;

// Edge path attribute texture uniforms
`).concat(i.uniformDeclarations,`

// Custom uniforms
`).concat(l.join(`
`),`

// Standard varyings
out vec4 v_color;
out float v_opacity;
out vec4 v_id;
out float v_thickness;       // Edge body thickness (in consistent units)
out float v_t;
out float v_tStart;
out float v_tEnd;
out float v_side;
out float v_antialiasingWidth;  // Anti-aliasing width (normalized: u_correctionRatio / thickness)
out vec2 v_source;
out vec2 v_target;
out float v_edgeLength;
`).concat(v?`
out float v_sourceNodeSize;  // Source node size (mirrored in labels/generator.ts as plain float)
out float v_targetNodeSize;  // Target node size (mirrored in labels/generator.ts as plain float)`:"",`
`).concat(h?`
out vec4 v_sourceColor;
out vec4 v_targetColor;`:"",`
// Zone varyings
out float v_zone;            // 0=tail, 1=body, 2=head
out float v_zoneT;           // Position within zone [0,1]
out float v_headLengthRatio; // Head length as ratio of thickness
out float v_tailLengthRatio; // Tail length as ratio of thickness
out float v_headWidthRatio;  // Head width factor
out float v_tailWidthRatio;  // Tail width factor

// Multi-path/extremity varyings
flat out int v_pathId;
flat out int v_headId;
flat out int v_tailId;

// Path/layer attribute varyings (fetched from edge attribute texture)
`).concat(i.vertexVaryingDeclarations,`

const float bias = 255.0 / 254.0;

// Width factor array for extremities (shared pool for head/tail)
const float EXTREMITY_WIDTH_FACTORS[`).concat(a.length,"] = float[](").concat(c,`);

// All path functions
`).concat(Ba(n),`

// Path selector functions
`).concat(Wa(n),`

// Node-data fetch helper (geometry texel of the two-texel node stride)
`).concat(we,`
`).concat(h?Di:"",`
// Per-edge clamp from the frame-pass (tStart, tEnd, straightenFactor, pathLength)
`).concat(rt,`

void main() {
  // Fetch edge data from edge texture (2 texels per edge)
  // Texel 0: sourceNodeIndex, targetNodeIndex, thickness, reserved
  // Texel 1: headLengthRatio, tailLengthRatio, pathId, (headId << 4) | tailId
  int edgeIdx = int(a_edgeIndex);

  // Hidden edges are flagged with a negative row by EdgeProgram.process(). Push
  // the whole primitive outside the clip volume: every vertex lands at the same
  // out-of-range position, so it is fully clipped and rasterizes nothing \u2014
  // neither to the frame buffer nor to the picking buffer.
  if (edgeIdx < 0) {
    gl_Position = vec4(2.0, 0.0, 0.0, 1.0);
    v_color = vec4(0.0);
    v_id = vec4(0.0);
    return;
  }

  int texel0Idx = edgeIdx * 2;
  int texel1Idx = edgeIdx * 2 + 1;
  ivec2 edgeTexCoord0 = ivec2(texel0Idx % u_edgeDataTextureWidth, texel0Idx / u_edgeDataTextureWidth);
  ivec2 edgeTexCoord1 = ivec2(texel1Idx % u_edgeDataTextureWidth, texel1Idx / u_edgeDataTextureWidth);
  vec4 edgeData0 = texelFetch(u_edgeDataTexture, edgeTexCoord0, 0);
  vec4 edgeData1 = texelFetch(u_edgeDataTexture, edgeTexCoord1, 0);

  // Unpack edge data
  int srcIdx = int(edgeData0.x);
  int tgtIdx = int(edgeData0.y);
  float a_thickness = edgeData0.z;
  // edgeData0.w is now reserved (curvature moved to path attribute texture)
  float a_headLengthRatio = edgeData1.x;
  float a_tailLengthRatio = edgeData1.y;
  int pathId = int(edgeData1.z);
  int extremityPacked = int(edgeData1.w);
  int headId = extremityPacked >> 4;
  int tailId = extremityPacked & 15;

  // Fetch path/layer attributes from edge attribute texture
`).concat(i.fetchCode,`

  // Assign path/layer attribute varyings
`).concat(i.varyingAssignments,`

  // Fetch source and target node geometry (texel 0 of the two-texel node stride)
  vec4 srcNodeData = readNodeData(u_nodeDataTexture, u_nodeDataTextureWidth, srcIdx);
  vec4 tgtNodeData = readNodeData(u_nodeDataTexture, u_nodeDataTextureWidth, tgtIdx);

  vec2 a_source = srcNodeData.xy;
  vec2 a_target = tgtNodeData.xy;
`).concat(v?`
  // Assign node size varyings early (path functions like loops need them during clamping)
  v_sourceNodeSize = srcNodeData.z;
  v_targetNodeSize = tgtNodeData.z;`:"",`
`).concat(h?`
  v_sourceColor = readNodeColor(u_nodeDataTexture, u_nodeDataTextureWidth, srcIdx);
  v_targetColor = readNodeColor(u_nodeDataTexture, u_nodeDataTextureWidth, tgtIdx);`:"",`

  // Convert thickness to WebGL units
  float minThickness = u_minEdgeThickness;
  float pixelsThickness = max(a_thickness, minThickness * u_sizeRatio);
  float webGLThickness = pixelsThickness * u_correctionRatio / u_sizeRatio;

  // Extremity parameters from ID lookups (shared pool)
  float headLengthRatio = a_headLengthRatio;
  float tailLengthRatio = a_tailLengthRatio;
  float headWidthFactor = EXTREMITY_WIDTH_FACTORS[headId];
  float tailWidthFactor = EXTREMITY_WIDTH_FACTORS[tailId];
  float minBodyLengthRatio = `).concat(J(f),`;

  // Per-edge values from the frame-pass texture (read by edge index).
  // tStart/tEnd are the ungated boundary clamps: re-apply the body's extremity
  // gating here (no extremity \u2192 body runs to the node center, 0/1).
  vec4 frameClamp = readFrameTexel(u_edgeFrameTexture, u_edgeFrameTextureWidth, edgeIdx);
  float tStart           = a_tailLengthRatio > 0.0 ? frameClamp.x : 0.0;
  float tEnd             = a_headLengthRatio > 0.0 ? frameClamp.y : 1.0;
  float straightenFactor = frameClamp.z;
  float pathLength       = frameClamp.w;

  // Anti-aliasing width (~1 pixel, normalized by thickness)
  float antialiasingWidth = u_correctionRatio / webGLThickness;

  float visibleLength = pathLength * (tEnd - tStart);

  // Compute extremity lengths in world units
  float headLength = headLengthRatio * webGLThickness;
  float tailLength = tailLengthRatio * webGLThickness;
  float minBodyLength = minBodyLengthRatio * webGLThickness;

  // Handle short edges: scale down extremities if needed
  float totalNeededLength = headLength + tailLength + minBodyLength;
  float extremityScale = 1.0;
  if (totalNeededLength > visibleLength && totalNeededLength > 0.0001) {
    extremityScale = visibleLength / totalNeededLength;
    headLength *= extremityScale;
    tailLength *= extremityScale;
  }

  // Convert lengths to t-values
  float headLengthT = pathLength > 0.0001 ? headLength / pathLength : 0.0;
  float tailLengthT = pathLength > 0.0001 ? tailLength / pathLength : 0.0;

  // Zone boundaries in t-space
  float tTailEnd = tStart + tailLengthT;
  float tHeadStart = tEnd - headLengthT;

  // Ensure body has non-negative length
  if (tTailEnd > tHeadStart) {
    float mid = (tStart + tEnd) * 0.5;
    tTailEnd = mid;
    tHeadStart = mid;
  }

  // Convert to webGL units for geometry expansion
  float aaWidthWebGL = antialiasingWidth * webGLThickness;

  // Extra geometry width for picking padding (0 in visual mode)
  #ifdef PICKING_MODE
    float pickingPaddingWebGL = u_pickingPadding * u_correctionRatio;
  #else
    float pickingPaddingWebGL = 0.0;
  #endif

  // Straight-line direction and normal (for blending when straightenFactor > 0)
  vec2 straightDir = length(a_target - a_source) > 0.0001
    ? normalize(a_target - a_source) : vec2(1.0, 0.0);
  vec2 straightNormal = vec2(-straightDir.y, straightDir.x);

  // Zone-based vertex processing using path selectors
  vec2 position;
  vec2 normal;
  float t;
  float zone = a_zone;
  float zoneT = a_zoneT;
  float side = a_side;

  // Scaled extremity width factors (geometry must be at least as wide as body)
  float scaledTailWidth = max(tailWidthFactor * extremityScale, 1.0);
  float scaledHeadWidth = max(headWidthFactor * extremityScale, 1.0);

  if (zone < 0.5) {
    // TAIL ZONE: rectangular quad with scaled width
    vec2 tang = queryPathTangent(pathId, tTailEnd, a_source, a_target);
    normal = vec2(-tang.y, tang.x);
    vec2 centerPos = mix(queryPathPosition(pathId, tStart, a_source, a_target),
                         queryPathPosition(pathId, tTailEnd, a_source, a_target), zoneT);
    float halfWidth = webGLThickness * scaledTailWidth * 0.5 + aaWidthWebGL + pickingPaddingWebGL;
    position = centerPos + normal * side * halfWidth;
    t = mix(tStart, tTailEnd, zoneT);

  } else if (zone < 1.5) {
    // BODY ZONE: follows path curvature with width = 1.0
    t = mix(tTailEnd, tHeadStart, zoneT);
    normal = queryPathNormal(pathId, t, a_source, a_target);
    float halfWidth = webGLThickness * 0.5 + aaWidthWebGL + pickingPaddingWebGL;
    position = queryPathPosition(pathId, t, a_source, a_target) + normal * side * halfWidth;

  } else {
    // HEAD ZONE: rectangular quad with scaled width
    vec2 tang = queryPathTangent(pathId, tHeadStart, a_source, a_target);
    normal = vec2(-tang.y, tang.x);
    vec2 centerPos = mix(queryPathPosition(pathId, tHeadStart, a_source, a_target),
                         queryPathPosition(pathId, tEnd, a_source, a_target), zoneT);
    float halfWidth = webGLThickness * scaledHeadWidth * 0.5 + aaWidthWebGL + pickingPaddingWebGL;
    position = centerPos + normal * side * halfWidth;
    t = mix(tHeadStart, tEnd, zoneT);
  }

  // Blend toward straight line based on path twist in extremity zones
  if (straightenFactor > 0.001) {
    float zoneWidth = zone < 0.5 ? webGLThickness * scaledTailWidth * 0.5 + aaWidthWebGL + pickingPaddingWebGL :
                      zone < 1.5 ? webGLThickness * 0.5 + aaWidthWebGL + pickingPaddingWebGL :
                      webGLThickness * scaledHeadWidth * 0.5 + aaWidthWebGL + pickingPaddingWebGL;
    vec2 straightPos = mix(a_source, a_target, t) + straightNormal * side * zoneWidth;
    position = mix(position, straightPos, straightenFactor);
  }

  gl_Position = vec4((u_matrix * vec3(position, 1.0)).xy, 0.0, 1.0);

  // Pass varyings to fragment shader
  v_color = a_color;
  v_color.a *= bias;
  v_opacity = a_opacity;
  v_id = a_id;
  v_thickness = webGLThickness;
  v_t = t;
  v_tStart = tStart;
  v_tEnd = tEnd;
  v_side = side;
  v_antialiasingWidth = antialiasingWidth;
  v_source = a_source;
  v_target = a_target;
  v_edgeLength = pathLength;

  // Zone varyings
  v_zone = zone;
  v_zoneT = zoneT;
  v_headLengthRatio = headLengthRatio * extremityScale;
  v_tailLengthRatio = tailLengthRatio * extremityScale;
  // Scale extremity width proportionally with length when crushed
  v_headWidthRatio = headWidthFactor * extremityScale;
  v_tailWidthRatio = tailWidthFactor * extremityScale;

  // Multi-path varyings
  v_pathId = pathId;
  v_headId = headId;
  v_tailId = tailId;
}
`);return p}function Il(n,a,t,e){var r=me([].concat(V(n),V(t))),i=Wt(r),o=new Set(["u_matrix","u_sizeRatio","u_correctionRatio","u_zoomRatio","u_pixelRatio","u_cameraAngle","u_minEdgeThickness","u_pickingPadding"]),s=new Set,l=[],u=function(b){!o.has(b.name)&&!s.has(b.name)&&(s.add(b.name),l.push("uniform ".concat(b.type," ").concat(b.name,";")))};n.forEach(function(g){return g.uniforms.forEach(u)}),a.forEach(function(g){return g.uniforms.forEach(u)}),t.forEach(function(g){return g.uniforms.forEach(u)});var d=a.map(function(g){var b;return J((b=g.baseRatio)!==null&&b!==void 0?b:.5)}).join(", "),c=function(b){var y,_;return a.length>1?"EXTREMITY_BASE_RATIOS[".concat(b,"]"):J((y=(_=a[0])===null||_===void 0?void 0:_.baseRatio)!==null&&y!==void 0?y:.5)},f=a.some(function(g){return Ae(g.length)?!0:g.length>0}),h=t.some(function(g){return g.needsNodeColors}),v=n.some(function(g){return g.needsNodeSize}),p=t.map(function(g,b){return"  // Layer ".concat(b+1,": ").concat(g.name,`
  color = blendOver(color, layer_`).concat(g.name,"(context));")}).join(`

`),m=`#version 300 es
precision highp float;

// Standard varyings
in vec4 v_color;
in float v_opacity;
in vec4 v_id;
in float v_thickness;       // Edge body thickness
in float v_t;
in float v_tStart;
in float v_tEnd;
in float v_side;
in float v_antialiasingWidth;  // Anti-aliasing width (normalized: u_correctionRatio / thickness)
in vec2 v_source;
in vec2 v_target;
in float v_edgeLength;
`.concat(v?`
in float v_sourceNodeSize;   // Source node size (mirrored in labels/generator.ts as plain float)
in float v_targetNodeSize;   // Target node size (mirrored in labels/generator.ts as plain float)`:"",`
`).concat(h?`
in vec4 v_sourceColor;
in vec4 v_targetColor;`:"",`
// Zone varyings
in float v_zone;            // 0=tail, 1=body, 2=head
in float v_zoneT;           // Position within zone [0,1]
in float v_headLengthRatio; // Head length as ratio of thickness (scaled for short edges)
in float v_tailLengthRatio; // Tail length as ratio of thickness (scaled for short edges)
in float v_headWidthRatio;  // Head width factor
in float v_tailWidthRatio;  // Tail width factor

// Multi-path/extremity varyings
flat in int v_pathId;
flat in int v_headId;
flat in int v_tailId;

// Path/layer attribute varyings (from vertex shader texture fetch)
`).concat(i.fragmentVaryingDeclarations,`

// Standard uniforms (needed by some path types)
uniform float u_sizeRatio;
uniform float u_correctionRatio;
uniform float u_cameraAngle;
#ifdef PICKING_MODE
uniform float u_pickingPadding;
#endif

// Custom uniforms
`).concat(l.join(`
`),`

// Fragment output (single target - picking handled via separate pass)
out vec4 fragColor;

`).concat(a.length>1?`// Base ratio array for extremities (shared pool for head/tail)
const float EXTREMITY_BASE_RATIOS[`.concat(a.length,"] = float[](").concat(d,");"):"",`

// EdgeContext struct
struct EdgeContext {
  float t;                   // Position along path [0, 1]
  float sdf;                 // Signed distance from centerline
  vec2 position;             // World position
  vec2 tangent;              // Path tangent
  vec2 normal;               // Path normal
  float thickness;           // Edge thickness
  float aaWidth;             // Anti-aliasing width
  float edgeLength;          // Total path length
  float tStart;              // Clamped start t
  float tEnd;                // Clamped end t
  float distanceFromSource;  // Arc distance from source
  float distanceToTarget;    // Arc distance to target
};

EdgeContext context;

// Alpha "over" compositing for layer blending
vec4 blendOver(vec4 bg, vec4 fg) {
  float a = fg.a;
  return vec4(mix(bg.rgb, fg.rgb, a), bg.a + a * (1.0 - bg.a));
}

// All path functions
`).concat(Ba(n),`

// Path selector functions
`).concat(Wa(n),`

// All extremity functions
`).concat(Rl(a),`

// Extremity SDF selector (shared pool for head/tail)
`).concat(Ll(a),`

// Layer functions
`).concat(t.map(function(g){return g.glsl}).join(`

`),`

// Helper: Compute arc length using path selector
float computeArcLengthMulti(int pathId, float t0, float t1, vec2 source, vec2 target, int samples) {
  float arcLen = 0.0;
  vec2 prev = queryPathPosition(pathId, t0, source, target);
  for (int i = 1; i <= samples; i++) {
    float t = t0 + (t1 - t0) * float(i) / float(samples);
    vec2 curr = queryPathPosition(pathId, t, source, target);
    arcLen += length(curr - prev);
    prev = curr;
  }
  return arcLen;
}

void main() {
  // Compute normalized t within visible edge (0 = start, 1 = end)
  float tNorm = (v_t - v_tStart) / max(v_tEnd - v_tStart, 0.0001);

  // Edge body half-thickness
  float halfThickness = v_thickness * 0.5;

  // Convert normalized AA width to webGL units (~1 pixel)
  float aaWidthWebGL = v_antialiasingWidth * v_thickness;

  // Distance from centerline based on v_side interpolation
  float zoneWidthFactor = v_zone < 0.5 ? v_tailWidthRatio :
                          v_zone < 1.5 ? 1.0 :
                          v_headWidthRatio;
  // In PICKING_MODE, inflate halfGeometryWidth to match the inflated vertex geometry
  #ifdef PICKING_MODE
    float halfGeometryWidth = halfThickness * zoneWidthFactor + aaWidthWebGL + u_pickingPadding * aaWidthWebGL;
  #else
    float halfGeometryWidth = halfThickness * zoneWidthFactor + aaWidthWebGL;
  #endif
  float distFromCenter = abs(v_side) * halfGeometryWidth;

  // Populate EdgeContext (for layer functions)
  context.t = tNorm;
  context.sdf = distFromCenter - halfThickness;
  context.position = queryPathPosition(v_pathId, v_t, v_source, v_target);
  context.tangent = queryPathTangent(v_pathId, v_t, v_source, v_target);
  context.normal = vec2(-context.tangent.y, context.tangent.x);
  context.thickness = v_thickness;
  context.aaWidth = aaWidthWebGL;
  context.edgeLength = v_edgeLength;
  context.tStart = v_tStart;
  context.tEnd = v_tEnd;

  // Compute arc distances
  float visibleLength = v_edgeLength * (v_tEnd - v_tStart);
  float pathT = v_t;
  float pathTNorm = tNorm;
`).concat(n.every(function(g){return g.linearParameterization})?`  // All paths have linear parameterization: t maps directly to arc distance
  context.distanceFromSource = pathTNorm * visibleLength;
  context.distanceToTarget = (1.0 - pathTNorm) * visibleLength;`:n.every(function(g){return!g.linearParameterization})?`  // No paths have linear parameterization: use numerical integration
  context.distanceFromSource = computeArcLengthMulti(v_pathId, v_tStart, pathT, v_source, v_target, 16);
  context.distanceToTarget = computeArcLengthMulti(v_pathId, pathT, v_tEnd, v_source, v_target, 16);`:`  // Mixed parameterization: use analytical for linear paths, numerical for others
  if (`.concat(n.filter(function(g){return g.linearParameterization}).map(function(g){return"v_pathId == ".concat(n.indexOf(g))}).join(" || "),`) {
    context.distanceFromSource = pathTNorm * visibleLength;
    context.distanceToTarget = (1.0 - pathTNorm) * visibleLength;
  } else {
    context.distanceFromSource = computeArcLengthMulti(v_pathId, v_tStart, pathT, v_source, v_target, 16);
    context.distanceToTarget = computeArcLengthMulti(v_pathId, pathT, v_tEnd, v_source, v_target, 16);
  }`),`

  // Compute SDF based on zone using extremity selector (shared pool)
  float bodySDF = distFromCenter - halfThickness;
  float finalSDF;

`).concat(f?`  // Base ratios, from baseRatioLookup
  float headBaseRatio = `.concat(c("v_headId"),`;
  float tailBaseRatio = `).concat(c("v_tailId"),`;

  if (v_zone < 0.5) {
    // TAIL ZONE: v_zoneT goes 0 (tip) to 1 (base)
    vec2 uv = vec2((1.0 - v_zoneT) * v_tailLengthRatio, v_side * v_tailWidthRatio * 0.5);
    float tailSDF = queryExtremitySDF(v_tailId, uv, v_tailLengthRatio, v_tailWidthRatio) * v_thickness;

    // Apply union only near base (v_zoneT > 1 - baseRatio)
    if (v_zoneT > 1.0 - tailBaseRatio) {
      finalSDF = min(tailSDF, bodySDF);
    } else {
      finalSDF = tailSDF;
    }
  } else if (v_zone < 1.5) {
    // BODY ZONE: distance from centerline
    finalSDF = bodySDF;
  } else {
    // HEAD ZONE: v_zoneT goes 0 (base) to 1 (tip)
    vec2 uv = vec2(v_zoneT * v_headLengthRatio, v_side * v_headWidthRatio * 0.5);
    float headSDF = queryExtremitySDF(v_headId, uv, v_headLengthRatio, v_headWidthRatio) * v_thickness;

    // Apply union only near base (v_zoneT < baseRatio)
    if (v_zoneT < headBaseRatio) {
      finalSDF = min(headSDF, bodySDF);
    } else {
      finalSDF = headSDF;
    }
  }`):`  // No extremity draws tail/head geometry, so every vertex is body zone.
  finalSDF = bodySDF;`,`

  #ifdef PICKING_MODE
    // Picking pass: output edge ID for pixels within the picking area
    if (finalSDF > u_pickingPadding * aaWidthWebGL) discard;
    fragColor = v_id;
  #else
`).concat(e?`    // Visual pass: anti-aliased edge with layers, edge opacity applied once
    float alpha = smoothstep(aaWidthWebGL, -aaWidthWebGL, finalSDF) * v_opacity;`:`    // Visual pass: hard-edged (no anti-aliasing gradient) edge with layers, edge opacity applied once
    float alpha = (finalSDF < 0.0 ? 1.0 : 0.0) * v_opacity;`,`
    if (alpha < 0.01) discard;

    // Apply layers sequentially with "over" compositing
    vec4 color = vec4(0.0);

`).concat(p,`

    // Mix with transparent to fade both color AND alpha (pre-multiplied alpha for correct blending)
    fragColor = mix(vec4(0.0), color, alpha);
  #endif
}
`);return m}function Nl(n,a,t){var e=Ae(a.length)?!0:a.length>0,r=Ae(t.length)?!0:t.length>0;if(n.generateConstantData){var i=n.generateConstantData();return{data:i.data,attributes:i.attributes,verticesPerEdge:i.verticesPerEdge}}return Fl(n.segments,e,r)}function Ca(n){var a,t=Ki(n),e=t.paths,r=t.extremities,i=t.layers,o=(a=n.antialias)!==null&&a!==void 0?a:!0,s=new Map,l=new Map,u=new Map,d=M(e),c;try{for(d.s();!(c=d.n()).done;){var f=c.value,h=M(r),v;try{for(h.s();!(v=h.n()).done;){var p=v.value,m=M(r),g;try{for(m.s();!(g=m.n()).done;){var b=g.value,y="".concat(f.name,":").concat(p.name,":").concat(b.name),_=Nl(f,p,b);s.set(y,_.verticesPerEdge),l.set(y,_.data);var x=M(_.attributes),T;try{for(x.s();!(T=x.n()).done;){var R=T.value;u.has(R.name)||u.set(R.name,R)}}catch($){x.e($)}finally{x.f()}}}catch($){m.e($)}finally{m.f()}}}catch($){h.e($)}finally{h.f()}}}catch($){d.e($)}finally{d.f()}var E=Array.from(u.values()),C={};E.forEach(function($,X){C[$.name]=X});var D=0,P="",w=M(s),F;try{for(w.s();!(F=w.n()).done;){var A=Z(F.value,2),L=A[0],I=A[1];I>D&&(D=I,P=L)}}catch($){w.e($)}finally{w.f()}var k=l.get(P)||[],N=P.split(":"),z=Z(N,1),G=z[0],U=e.find(function($){return $.name===G}),H=[];U!=null&&U.generateConstantData?H=U.generateConstantData().attributes:H=[{name:"a_zone"},{name:"a_zoneT"},{name:"a_side"}];var Q=k.map(function($){var X=new Array(E.length).fill(0);return H.forEach(function(se,re){var de=C[se.name];de!==void 0&&re<$.length&&(X[de]=$[re])}),X});return{vertexShader:kl(e,r,i,E),fragmentShader:Il(e,r,i,o),uniforms:Al(e,r,i),attributes:zl(),verticesPerEdge:D,constantData:Q,constantAttributes:E,vertexCountsPerCombination:s,constantDataPerCombination:l}}function zl(n,a,t){return[{name:"a_edgeIndex",size:1,type:Gt},{name:"a_color",size:4,type:ci,normalized:!0},{name:"a_id",size:4,type:ci,normalized:!0},{name:"a_opacity",size:1,type:Gt}]}var Gl=`#version 300 es
precision highp float;

in vec4 v_clamp;

// RGBA32F target: stores (tStart, tEnd, straightenFactor, pathLength).
out vec4 fragColor;

void main() {
  fragColor = v_clamp;
}
`,Qi=(function(){function n(a,t){q(this,n),S(this,"uniformLocations",{});var e=t.paths,r=t.extremities,i=t.layers,o=t.nodeShapes,s=t.nodeLayers;this.gl=a,this.hasAttributeData=me([].concat(V(e),V(i))).floatsPerItem>0,this.hasNodeAttributeData=Object.keys(mt(o,s).offsets).length>0,this.vertexShader=In(a,Pl(e,r,i,o,s)),this.fragmentShader=Nn(a,Gl),this.program=zn(a,[this.vertexShader,this.fragmentShader]);var l=new Set;this.customUniforms=[];for(var u=0,d=[].concat(V(e),V(r));u<d.length;u++){var c=d[u],f=M(c.uniforms),h;try{for(f.s();!(h=f.n()).done;){var v=h.value;l.has(v.name)||(l.add(v.name),this.customUniforms.push(v))}}catch(y){f.e(y)}finally{f.f()}}var p=["u_sizeRatio","u_correctionRatio","u_cameraAngle","u_minEdgeThickness","u_nodeDataTexture","u_nodeDataTextureWidth","u_minNodeSize","u_edgeDataTexture","u_edgeDataTextureWidth","u_edgeAttributeTexture","u_edgeAttributeTextureWidth","u_edgeAttributeTexelsPerEdge","u_layerAttributeTexture","u_layerAttributeTextureWidth","u_layerAttributeTexelsPerNode","u_frameTextureWidth","u_frameTextureHeight"].concat(V(this.customUniforms.map(function(y){return y.name}))),m=M(p),g;try{for(m.s();!(g=m.n()).done;){var b=g.value;this.uniformLocations[b]=a.getUniformLocation(this.program,b)}}catch(y){m.e(y)}finally{m.f()}this.vao=a.createVertexArray()}return Y(n,[{key:"run",value:function(t,e,r,i,o){if(r!==0){var s=this.gl,l=this.uniformLocations;s.useProgram(this.program),s.bindVertexArray(this.vao),l.u_sizeRatio&&s.uniform1f(l.u_sizeRatio,t.sizeRatio),l.u_correctionRatio&&s.uniform1f(l.u_correctionRatio,t.correctionRatio),l.u_cameraAngle&&s.uniform1f(l.u_cameraAngle,t.cameraAngle),l.u_minEdgeThickness&&s.uniform1f(l.u_minEdgeThickness,t.minEdgeThickness),l.u_nodeDataTexture&&s.uniform1i(l.u_nodeDataTexture,t.nodeDataTextureUnit),l.u_nodeDataTextureWidth&&s.uniform1i(l.u_nodeDataTextureWidth,t.nodeDataTextureWidth),l.u_minNodeSize&&s.uniform1f(l.u_minNodeSize,t.minNodeSize*t.sizeRatio),l.u_edgeDataTexture&&s.uniform1i(l.u_edgeDataTexture,t.edgeDataTextureUnit),l.u_edgeDataTextureWidth&&s.uniform1i(l.u_edgeDataTextureWidth,t.edgeDataTextureWidth),l.u_frameTextureWidth&&s.uniform1f(l.u_frameTextureWidth,e.getTextureWidth()),l.u_frameTextureHeight&&s.uniform1f(l.u_frameTextureHeight,e.getTextureHeight()),this.hasAttributeData&&i&&(i.bind(He),l.u_edgeAttributeTexture&&s.uniform1i(l.u_edgeAttributeTexture,He),l.u_edgeAttributeTextureWidth&&s.uniform1i(l.u_edgeAttributeTextureWidth,i.getTextureWidth()),l.u_edgeAttributeTexelsPerEdge&&s.uniform1i(l.u_edgeAttributeTexelsPerEdge,i.getTexelsPerItem())),this.hasNodeAttributeData&&o&&(o.bind(Ue),l.u_layerAttributeTexture&&s.uniform1i(l.u_layerAttributeTexture,Ue),l.u_layerAttributeTextureWidth&&s.uniform1i(l.u_layerAttributeTextureWidth,o.getTextureWidth()),l.u_layerAttributeTexelsPerNode&&s.uniform1i(l.u_layerAttributeTexelsPerNode,o.getTexelsPerItem()));var u=M(this.customUniforms),d;try{for(u.s();!(d=u.n()).done;){var c=d.value;Na(s,this.uniformLocations[c.name],c)}}catch(f){u.e(f)}finally{u.f()}e.bindAsRenderTarget(),s.disable(s.BLEND),s.disable(s.DEPTH_TEST),s.drawArrays(s.POINTS,0,r),s.bindFramebuffer(s.FRAMEBUFFER,null),s.bindVertexArray(null)}}},{key:"kill",value:function(){var t=this.gl;t.deleteProgram(this.program),t.deleteShader(this.vertexShader),t.deleteShader(this.fragmentShader),t.deleteVertexArray(this.vao)}}])})();function Nt(n,a,t,e,r,i){if(n.length===1)return"".concat(e," ").concat(a,"(int pathId, ").concat(r,`) {
  return path_`).concat(n[0].name,"_").concat(t,"(").concat(i,`);
}`);var o=n.map(function(s,l){return"    case ".concat(l,": return path_").concat(s.name,"_").concat(t,"(").concat(i,");")}).join(`
`);return"".concat(e," ").concat(a,"(int pathId, ").concat(r,`) {
  switch (pathId) {
`).concat(o,`
    default: return path_`).concat(n[0].name,"_").concat(t,"(").concat(i,`);
  }
}`)}var Ml=`
vec3 computeEdgeLabelBodyBounds(
  float tStart, float tEnd, float pathLength,
  float webGLThickness, float headLengthRatio, float tailLengthRatio
) {
  float visibleLength = pathLength * (tEnd - tStart);

  float headLength = headLengthRatio * webGLThickness;
  float tailLength = tailLengthRatio * webGLThickness;
  float totalNeededLength = headLength + tailLength;
  if (totalNeededLength > visibleLength && totalNeededLength > 0.0001) {
    float extremityScale = visibleLength / totalNeededLength;
    headLength *= extremityScale;
    tailLength *= extremityScale;
  }

  float bodyStartDist = tStart * pathLength + tailLength;
  float bodyEndDist = tEnd * pathLength - headLength;
  return vec3(bodyStartDist, bodyEndDist, max(bodyEndDist - bodyStartDist, 0.0));
}
`;function Ol(n,a){var t=J(n),e=J(a);return`
float computeEdgeLabelAlpha(float bodyLength, float textWidthWebGL) {
  float ratio = textWidthWebGL > 0.0001 ? min(bodyLength / textWidthWebGL, 1.0) : 1.0;
  if (ratio < `.concat(t,`) return 0.0;
  if (ratio < `).concat(e,") return (ratio - ").concat(t,") / (").concat(e," - ").concat(t,`);
  return 1.0;
}
`)}var Bl=`
float computeEdgeLabelScreenDir(int pathId, float t, vec2 source, vec2 target, mat3 matrix) {
  vec2 tangent = queryPathTangent(pathId, t, source, target);
  return (matrix * vec3(tangent, 0.0)).x < 0.0 ? -1.0 : 1.0;
}
`,Wl=`
float computeEdgeLabelPerpOffset(
  float positionMode,
  float halfThickness, float marginWebGL, float halfTextHeight,
  float readingSign, float screenDir
) {
  float magnitude = halfThickness + marginWebGL + halfTextHeight;
  if (positionMode == 1.0) return magnitude * readingSign;
  if (positionMode == 2.0) return -magnitude * readingSign;
  if (positionMode == 3.0) return magnitude * screenDir;
  return 0.0;
}
`;function Ji(n){var a=n.paths,t=n.minVisibilityThreshold,e=n.fullVisibilityThreshold,r=a.some(function(s){return s.hasSharpCorners}),i=a.map(function(s){return"// --- Path: ".concat(s.name,` ---
`).concat(s.glsl,`

// Tangent/normal functions: analytical if provided, otherwise numerical
`).concat(s.analyticalTangentGlsl||qi(s.name),`

// Auto-generated fallbacks for any missing path functions
`).concat(Yi(s.name,s.glsl),`

// Corner skip helpers (for paths with sharp corners like step/taxi)
`).concat(s.cornerSkipGlsl||"",`
`)}).join(`
`),o=r?`// Corner function selectors (only some paths have sharp corners)
vec2 queryGetCornerTs(int pathId, vec2 source, vec2 target) {
  switch (pathId) {
`.concat(a.map(function(s,l){return s.hasSharpCorners?"    case ".concat(l,": return path_").concat(s.name,"_getCornerTs(source, target);"):"    case ".concat(l,": return vec2(-1.0, -1.0); // No corners for ").concat(s.name)}).join(`
`),`
    default: return vec2(-1.0, -1.0);
  }
}

vec2 queryGetCornerConcavity(int pathId, vec2 source, vec2 target, float perpOffset) {
  switch (pathId) {
`).concat(a.map(function(s,l){return s.hasSharpCorners?"    case ".concat(l,": return path_").concat(s.name,"_getCornerConcavity(source, target, perpOffset);"):"    case ".concat(l,": return vec2(0.0, 0.0); // No corners for ").concat(s.name)}).join(`
`),`
    default: return vec2(0.0, 0.0);
  }
}`):"";return`
// ============================================================================
// Node data fetch (geometry texel) and per-edge clamp fetch (edge-frame texture)
// ============================================================================

`.concat(we,`
`).concat(rt,`

// ============================================================================
// Path Functions (one block per path)
// ============================================================================

`).concat(i,`

// ============================================================================
// Path Query Selectors (dispatch by pathId)
// ============================================================================

`).concat(Nt(a,"queryPathPosition","position","vec2","float t, vec2 source, vec2 target","t, source, target"),`

`).concat(Nt(a,"queryPathTangent","tangent","vec2","float t, vec2 source, vec2 target","t, source, target"),`

`).concat(Nt(a,"queryPathNormal","normal","vec2","float t, vec2 source, vec2 target","t, source, target"),`

`).concat(Nt(a,"queryPathLength","length","float","vec2 source, vec2 target","source, target"),`

`).concat(Nt(a,"queryPathTAtDistance","t_at_distance","float","float dist, vec2 source, vec2 target","dist, source, target"),`

`).concat(o,`

// ============================================================================
// Shared helpers (body bounds, alpha ramp, screen direction, perpendicular offset)
// ============================================================================

`).concat(Ml,`
`).concat(Ol(t,e),`
`).concat(Bl,`
`).concat(Wl,`
`)}var Ul=De.fontSize,Hl=new Map,eo=24,fi=(eo+1)*2;function $l(n){var a=n.paths,t=n.fontSizeMode,e=n.headLengthRatio,r=n.tailLengthRatio,i=n.minVisibilityThreshold,o=n.fullVisibilityThreshold,s=n.keepUpright,l=t==="scaled",u=Ie(),d=me([].concat(V(a),[u])),c=Wt(d),f=`#version 300 es

// Per-instance attributes
in float a_edgeIndex;
in float a_edgeAttrIndex;
in float a_baseFontSize;
in float a_totalTextWidth;
in float a_positionMode;
in float a_margin;
in float a_padding;
in vec4 a_color;
in vec4 a_id;

// Per-vertex (constant) attribute: strip vertex index
in float a_vertexIndex;

uniform mat3 u_matrix;
uniform float u_sizeRatio;
uniform float u_correctionRatio;
uniform float u_pixelRatio;
uniform float u_cameraAngle;
uniform vec2 u_resolution;
uniform sampler2D u_nodeDataTexture;
uniform int u_nodeDataTextureWidth;
uniform sampler2D u_edgeDataTexture;
uniform int u_edgeDataTextureWidth;
uniform sampler2D u_edgeFrameTexture; // Per-edge clamp (tStart, tEnd, straightenFactor, pathLength)
uniform int u_edgeFrameTextureWidth;
`.concat(l?"uniform float u_zoomSizeRatio;":"",`

`).concat(c.uniformDeclarations,`

out vec4 v_color;
out vec4 v_id;
out float v_alphaModifier;

const float ATLAS_FONT_SIZE = `).concat(J(Ul),`;
const float HEAD_RATIO = `).concat(J(e),`;
const float TAIL_RATIO = `).concat(J(r),`;
const int RIBBON_SEGMENTS = `).concat(eo,`;

// Path attribute varyings (declared as plain locals since this shader has no FS inputs for them)
`).concat(c.vertexVaryingDeclarations.replace(/out /g,""),`

// Node size variables used by some path functions (self-loops, etc.)
float v_sourceNodeSize;
float v_targetNodeSize;

// Shared preamble: shape SDFs, path functions + selectors, clamp, helpers.
`).concat(Ji({paths:a,minVisibilityThreshold:i,fullVisibilityThreshold:o}),`

void main() {
  int vIdx = int(a_vertexIndex);
  int pairIdx = vIdx / 2;
  int side = vIdx - pairIdx * 2; // 0 = left/bottom, 1 = right/top

  // --- Fetch edge data (2 texels per edge) ---
  int edgeIdx = int(a_edgeIndex);
  int texel0Idx = edgeIdx * 2;
  int texel1Idx = edgeIdx * 2 + 1;
  ivec2 e0 = ivec2(texel0Idx % u_edgeDataTextureWidth, texel0Idx / u_edgeDataTextureWidth);
  ivec2 e1 = ivec2(texel1Idx % u_edgeDataTextureWidth, texel1Idx / u_edgeDataTextureWidth);
  vec4 edgeData0 = texelFetch(u_edgeDataTexture, e0, 0);
  vec4 edgeData1 = texelFetch(u_edgeDataTexture, e1, 0);

  int srcIdx = int(edgeData0.x);
  int tgtIdx = int(edgeData0.y);
  float thickness = edgeData0.z;
  int pathId = int(edgeData1.z);

  // --- Fetch path attributes (curvature, etc.) ---
  {
    int edgeIdx = int(a_edgeAttrIndex);
`).concat(c.fetchCode,`
`).concat(c.varyingAssignments,`
  }

  // --- Fetch node data: geometry (texel 0) + rotation flags (texel 1) ---
  vec4 srcN = readNodeData(u_nodeDataTexture, u_nodeDataTextureWidth, srcIdx);
  vec4 tgtN = readNodeData(u_nodeDataTexture, u_nodeDataTextureWidth, tgtIdx);

  vec2 source = srcN.xy;
  vec2 target = tgtN.xy;
  float sourceSize = srcN.z;
  float targetSize = tgtN.z;
  v_sourceNodeSize = sourceSize;
  v_targetNodeSize = targetSize;

  // --- Pixel-to-graph and label-size-to-graph conversions ---
  float matrixScaleX = length(vec2(u_matrix[0][0], u_matrix[1][0]));
  float pixelToGraph = 2.0 / (matrixScaleX * u_resolution.x);
  // Label sizes are in pixels, and scaled ones follow the zoom.
  float sizeToGraph = `).concat(l?"pixelToGraph * u_zoomSizeRatio":"pixelToGraph",`;

  float webGLThickness = thickness * u_correctionRatio / u_sizeRatio;

  // --- Body bounds (shared with edge label shader) ---
  vec4 edgeClamp = readFrameTexel(u_edgeFrameTexture, u_edgeFrameTextureWidth, edgeIdx);
  vec3 bodyBounds = computeEdgeLabelBodyBounds(
    edgeClamp.x, edgeClamp.y, edgeClamp.w,
    webGLThickness, HEAD_RATIO, TAIL_RATIO
  );
  float bodyStartDist = bodyBounds.x;
  float bodyEndDist = bodyBounds.y;
  float bodyLength = bodyBounds.z;

  // --- Text dimensions ---
  float baseFontSize = a_baseFontSize;
  float textWidthWebGL = a_totalTextWidth * baseFontSize / ATLAS_FONT_SIZE * sizeToGraph;
  float halfTextHeight = baseFontSize * 0.35 * sizeToGraph;
  float marginWebGL = a_margin * sizeToGraph;
  float paddingWebGL = a_padding * pixelToGraph;

  // --- Alpha modifier (shared with edge label shader) ---
  float alphaModifier = computeEdgeLabelAlpha(bodyLength, textWidthWebGL);
  if (alphaModifier <= 0.0 || textWidthWebGL <= 0.0) {
    gl_Position = vec4(2.0, 0.0, 0.0, 1.0);
    v_color = vec4(0.0);
    v_id = vec4(0.0);
    v_alphaModifier = 0.0;
    return;
  }

  // --- Perpendicular offset (shared with edge label shader) ---
  float bodyCenterDist = (bodyStartDist + bodyEndDist) * 0.5;
  float centerT = queryPathTAtDistance(pathId, bodyCenterDist, source, target);
  float screenDir = computeEdgeLabelScreenDir(pathId, centerT, source, target, u_matrix);
  float readingSign = `).concat(s?"screenDir":"1.0",`;
  float halfThickness = webGLThickness * 0.5;
  float perpOffset = computeEdgeLabelPerpOffset(
    a_positionMode, halfThickness, marginWebGL, halfTextHeight, readingSign, screenDir
  );

  // --- Ribbon span (clipped to body) ---
  float halfTextWebGL = textWidthWebGL * 0.5;
  float labelStartDist = max(bodyCenterDist - halfTextWebGL, bodyStartDist);
  float labelEndDist = min(bodyCenterDist + halfTextWebGL, bodyEndDist);

  // Sample centerline at this pair, then apply perpendicular offset.
  // The ribbon follows the centerline path (simple & robust); for curved edges
  // this closely matches the offset path the characters sit on.
  float u = float(pairIdx) / float(RIBBON_SEGMENTS);
  float arcDist = mix(labelStartDist, labelEndDist, u);
  float t = queryPathTAtDistance(pathId, arcDist, source, target);
  vec2 pos = queryPathPosition(pathId, t, source, target);
  vec2 tan = queryPathTangent(pathId, t, source, target);
  vec2 perp = vec2(-tan.y, tan.x);

  vec2 centerPos = pos + perp * perpOffset;

  float halfRibbon = halfTextHeight + paddingWebGL;
  float sideSign = side == 0 ? -1.0 : 1.0;
  vec2 ribbonPos = centerPos + perp * (sideSign * halfRibbon);

  vec3 clipPos = u_matrix * vec3(ribbonPos, 1.0);
  gl_Position = vec4(clipPos.xy, 0.0, 1.0);

  v_color = a_color;
  v_id = a_id;
  v_alphaModifier = alphaModifier;
}
`);return f}var Vl=`#version 300 es
precision highp float;

in vec4 v_color;
in vec4 v_id;
in float v_alphaModifier;

out vec4 fragColor;

void main() {
#ifdef PICKING_MODE
  if (v_alphaModifier <= 0.0) discard;
  fragColor = v_id;
#else
  float alpha = v_color.a * v_alphaModifier;
  if (alpha <= 0.0) discard;
  fragColor = vec4(v_color.rgb * alpha, alpha);
#endif
}
`;function to(n,a,t,e){var r=e.shaderConfig,i=r.paths,o=r.fontSizeMode;if(i.length===0)throw new Error("createEdgeLabelBackgroundProgram: shaderConfig must declare at least one path");var s=Ie(),l=me([].concat(V(i),[s])),u=Wn([].concat(V(i),[s]),l),d=$l(r),c=(function(f){function h(v,p,m){var g;return q(this,h),g=ne(this,h,[v,p,m]),S(g,"totalCount",0),S(g,"bufferCapacity",0),S(g,"edgeAttributeTexture",null),g.edgeAttributeTexture=new Bn(v,l),g.packedAttributeData=new Float32Array(l.floatsPerItem),g}return ae(h,f),Y(h,[{key:"getDefinition",value:function(){for(var p=WebGL2RenderingContext,m=p.FLOAT,g=p.UNSIGNED_BYTE,b=p.TRIANGLE_STRIP,y=[],_=0;_<fi;_++)y.push([_]);var x=["u_matrix","u_sizeRatio","u_correctionRatio","u_pixelRatio","u_cameraAngle","u_resolution","u_nodeDataTexture","u_nodeDataTextureWidth","u_minNodeSize","u_edgeDataTexture","u_edgeDataTextureWidth","u_edgeFrameTexture","u_edgeFrameTextureWidth"];return o==="scaled"&&x.push("u_zoomSizeRatio"),l.floatsPerItem>0&&x.push("u_edgeAttributeTexture","u_edgeAttributeTextureWidth","u_edgeAttributeTexelsPerEdge"),{VERTICES:fi,VERTEX_SHADER_SOURCE:d,FRAGMENT_SHADER_SOURCE:Vl,METHOD:b,UNIFORMS:x,ATTRIBUTES:[{name:"a_edgeIndex",size:1,type:m},{name:"a_edgeAttrIndex",size:1,type:m},{name:"a_baseFontSize",size:1,type:m},{name:"a_totalTextWidth",size:1,type:m},{name:"a_positionMode",size:1,type:m},{name:"a_margin",size:1,type:m},{name:"a_padding",size:1,type:m},{name:"a_color",size:4,type:g,normalized:!0},{name:"a_id",size:4,type:g,normalized:!0}],CONSTANT_ATTRIBUTES:[{name:"a_vertexIndex",size:1,type:m}],CONSTANT_DATA:y}}},{key:"processEdgeLabelBackground",value:function(p,m,g){var b=0;if(this.edgeAttributeTexture&&l.floatsPerItem>0){b=this.edgeAttributeTexture.allocate(m);var y=this.packedAttributeData;Un(u,g.edgeAttributes,y,"",Hl,0),this.edgeAttributeTexture.updateAllAttributes(m,y)}var _=this.floats,x=this.ints,T=p*this.STRIDE;_[T++]=g.edgeIndex,_[T++]=b,_[T++]=g.baseFontSize,_[T++]=g.totalTextWidth,_[T++]=g.positionMode,_[T++]=g.margin,_[T++]=g.padding,_[T++]=g.color,x[T++]=g.id}},{key:"setUniforms",value:function(p,m){var g=m.gl,b=m.uniformLocations;if(g.uniformMatrix3fv(b.u_matrix,!1,p.matrix),g.uniform1f(b.u_sizeRatio,p.sizeRatio),g.uniform1f(b.u_correctionRatio,p.correctionRatio),g.uniform1f(b.u_pixelRatio,p.pixelRatio),g.uniform1f(b.u_cameraAngle,p.cameraAngle),g.uniform2f(b.u_resolution,p.width,p.height),b.u_nodeDataTexture!==void 0&&g.uniform1i(b.u_nodeDataTexture,p.nodeDataTextureUnit),b.u_nodeDataTextureWidth!==void 0&&g.uniform1i(b.u_nodeDataTextureWidth,p.nodeDataTextureWidth),b.u_minNodeSize!==void 0&&g.uniform1f(b.u_minNodeSize,p.minNodeSize*p.sizeRatio),b.u_edgeDataTexture!==void 0&&g.uniform1i(b.u_edgeDataTexture,p.edgeDataTextureUnit),b.u_edgeDataTextureWidth!==void 0&&g.uniform1i(b.u_edgeDataTextureWidth,p.edgeDataTextureWidth),b.u_edgeFrameTexture!==void 0&&g.uniform1i(b.u_edgeFrameTexture,p.edgeFrameTextureUnit),b.u_edgeFrameTextureWidth!==void 0&&g.uniform1i(b.u_edgeFrameTextureWidth,p.edgeFrameTextureWidth),o==="scaled"&&b.u_zoomSizeRatio!==void 0){var y=this.renderer.getSetting("zoomToSizeRatioFunction");g.uniform1f(b.u_zoomSizeRatio,1/y(p.zoomRatio))}this.edgeAttributeTexture&&l.floatsPerItem>0&&b.u_edgeAttributeTexture!==void 0&&(this.edgeAttributeTexture.bind(He),g.uniform1i(b.u_edgeAttributeTexture,He),g.uniform1i(b.u_edgeAttributeTextureWidth,this.edgeAttributeTexture.getTextureWidth()),g.uniform1i(b.u_edgeAttributeTexelsPerEdge,this.edgeAttributeTexture.getTexelsPerItem()))}},{key:"renderProgram",value:function(p,m){this.edgeAttributeTexture&&l.floatsPerItem>0&&this.edgeAttributeTexture.upload(),ie(h,"renderProgram",this,3)([p,m])}},{key:"kill",value:function(){this.edgeAttributeTexture&&(this.edgeAttributeTexture.kill(),this.edgeAttributeTexture=null),ie(h,"kill",this,3)([])}},{key:"drawWebGL",value:function(p,m){var g=m.gl;this.totalCount!==0&&g.drawArraysInstanced(g.TRIANGLE_STRIP,0,this.VERTICES,this.totalCount)}},{key:"reallocate",value:function(p){this.totalCount=p,p>this.bufferCapacity&&(this.bufferCapacity=Math.max(p,Math.ceil(this.bufferCapacity*1.5)||10),ie(h,"reallocate",this,3)([this.bufferCapacity]))}}])})(Ve);return new c(n,a,t)}function no(n){var a,t,e,r,i,o;return{paths:n.paths,headLengthRatio:(a=n.headLengthRatio)!==null&&a!==void 0?a:0,tailLengthRatio:(t=n.tailLengthRatio)!==null&&t!==void 0?t:0,fontSizeMode:(e=n.fontSizeMode)!==null&&e!==void 0?e:"fixed",minVisibilityThreshold:(r=n.minVisibilityThreshold)!==null&&r!==void 0?r:.7,fullVisibilityThreshold:(i=n.fullVisibilityThreshold)!==null&&i!==void 0?i:.8,keepUpright:(o=n.keepUpright)!==null&&o!==void 0?o:!0}}var jl=De.fontSize,Xl=17/64;function ql(n){var a=n.paths,t=n.hasBorder,e=t===void 0?!1:t,r=n.fontSizeMode,i=r===void 0?"fixed":r,o=n.minVisibilityThreshold,s=o===void 0?.5:o,l=n.fullVisibilityThreshold,u=l===void 0?.6:l,d=n.keepUpright,c=d===void 0?!0:d,f=i==="scaled",h=a.some(function(b){return b.hasSharpCorners}),v=Ie(),p=me([].concat(V(a),[v])),m=Wt(p),g=`#version 300 es

// ============================================================================
// Attributes - Per Character (Instanced)
// ============================================================================

// Edge geometry: indices for texture lookup
// Edge data (source/target node indices, thickness, head/tail ratios) is fetched from edge data texture
// Edge path attributes (curvature, etc.) are fetched from edge attribute texture
in float a_edgeIndex;       // Index into edge data texture
in float a_edgeAttrIndex;   // Index into edge attribute texture (for curvature, etc.)
in float a_baseFontSize;    // Base font size in pixels (per-label)

// Character metrics (in glyph units = atlas font size pixels)
in vec4 a_charMetrics;      // (charTextOffset, charAdvance, totalTextWidth, positionMode)
in vec4 a_charDims;         // (charSize.x, charSize.y, charOffset.x, charOffset.y)

// Atlas texture coordinates
in vec4 a_texCoords;        // (x, y, width, height) in atlas pixels

// Label parameters
in vec2 a_labelParams;      // (margin, atlas layer)

// Appearance
in vec4 a_color;            // Character color (RGBA, normalized)
`.concat(e?"in vec4 a_borderColor;      // Border color (RGBA, normalized)":"",`

// ============================================================================
// Attributes - Per Vertex (Constant)
// ============================================================================

in vec2 a_quadCorner;       // Quad corner: (0,0), (1,0), (0,1), (1,1)

// ============================================================================
// Uniforms
// ============================================================================

uniform mat3 u_matrix;
uniform float u_sizeRatio;
uniform float u_correctionRatio;
uniform float u_pixelRatio;
uniform float u_cameraAngle;    // Required by node shape SDFs
// u_sdfBufferPixels kept for ABI compatibility but unused in shader
uniform float u_sdfBufferPixels;
uniform vec2 u_resolution;
uniform vec2 u_atlasSize;
uniform sampler2D u_nodeDataTexture; // Shared texture with node position/size/shape data
uniform int u_nodeDataTextureWidth;  // Width of 2D node data texture for coordinate calculation
uniform sampler2D u_edgeDataTexture; // Shared texture with edge data
uniform int u_edgeDataTextureWidth;  // Width of 2D edge data texture for coordinate calculation
uniform sampler2D u_edgeFrameTexture; // Per-edge clamp (tStart, tEnd, straightenFactor, pathLength)
uniform int u_edgeFrameTextureWidth;
`).concat(f?"uniform float u_zoomSizeRatio;  // Zoom-based size ratio from zoomToSizeRatioFunction":"",`

// Edge path attribute texture uniforms (for curvature and other path attributes)
`).concat(m.uniformDeclarations,`

// ============================================================================
// Varyings
// ============================================================================

out vec3 v_texCoord;
out vec4 v_color;
`).concat(e?"out vec4 v_borderColor;":"",`
out float v_edgeFade;  // 0 = fully visible, 1 = fully faded (outside body)
out float v_alphaModifier;  // 0-1 based on label visibility ratio
out float v_fontScale;  // Ratio of rendered font size to atlas font size
`).concat(e?"out float v_positionMode;  // Position mode for conditional border (0=over needs border)":"",`

// ============================================================================
// Constants
// ============================================================================

const float bias = 255.0 / 254.0;
const float FADE_WIDTH_PIXELS = 15.0;  // Width of fade gradient in pixels
const float ATLAS_FONT_SIZE = `).concat(J(jl),`;  // Base font size used in SDF atlas
const float VERTICAL_CENTER_RATIO = `).concat(J(Xl),`;  // Baseline to visual center ratio

// ============================================================================
// Path Attribute Variables (set in main, used by path functions)
// ============================================================================
// Path attributes are fetched from the edge attribute texture and stored in
// variables with v_ prefix (e.g., v_curvature) for path functions to access.
`).concat(m.vertexVaryingDeclarations.replace(/out /g,""),`

// Node size variables (set in main, used by some path functions like loops).
// These mirror the v_sourceNodeSize / v_targetNodeSize varyings in generator.ts,
// but are plain floats here since the label shader is vertex-only.
float v_sourceNodeSize;
float v_targetNodeSize;

// Shared preamble: shape SDFs, path functions + selectors, clamp, helpers.
`).concat(Ji({paths:a,minVisibilityThreshold:s,fullVisibilityThreshold:u}),`

// ============================================================================
// Main
// ============================================================================

void main() {
  // -------------------------------------------------------------------------
  // Fetch edge data from edge texture (2 texels per edge)
  // -------------------------------------------------------------------------
  // Texel 0: sourceNodeIndex, targetNodeIndex, thickness, reserved
  // Texel 1: headLengthRatio, tailLengthRatio, pathId, extremityIds
  int edgeIdx = int(a_edgeIndex);
  int texel0Idx = edgeIdx * 2;
  int texel1Idx = edgeIdx * 2 + 1;
  ivec2 edgeTexCoord0 = ivec2(texel0Idx % u_edgeDataTextureWidth, texel0Idx / u_edgeDataTextureWidth);
  ivec2 edgeTexCoord1 = ivec2(texel1Idx % u_edgeDataTextureWidth, texel1Idx / u_edgeDataTextureWidth);
  vec4 edgeData0 = texelFetch(u_edgeDataTexture, edgeTexCoord0, 0);
  vec4 edgeData1 = texelFetch(u_edgeDataTexture, edgeTexCoord1, 0);

  // Unpack edge data
  int srcIdx = int(edgeData0.x);
  int tgtIdx = int(edgeData0.y);
  float thickness = edgeData0.z;
  // edgeData0.w is reserved
  float headLengthRatio = edgeData1.x;
  float tailLengthRatio = edgeData1.y;
  int pathId = int(edgeData1.z);  // Path type for multi-path support
  float baseFontSize = a_baseFontSize;

  // -------------------------------------------------------------------------
  // Fetch path attributes from edge attribute texture
  // -------------------------------------------------------------------------
  // Note: The fetch code uses 'edgeIdx' variable, so we set it to the attribute texture index
  {
    int edgeIdx = int(a_edgeAttrIndex);  // Use attribute texture index for path attributes
`).concat(m.fetchCode,`
`).concat(m.varyingAssignments,`
  }

  // -------------------------------------------------------------------------
  // Fetch node data from node texture (geometry texel + rotation-flags texel)
  // -------------------------------------------------------------------------
  vec4 srcNodeData = readNodeData(u_nodeDataTexture, u_nodeDataTextureWidth, srcIdx);
  vec4 tgtNodeData = readNodeData(u_nodeDataTexture, u_nodeDataTextureWidth, tgtIdx);

  vec2 source = srcNodeData.xy;
  vec2 target = tgtNodeData.xy;
  float sourceSize = srcNodeData.z;
  float targetSize = tgtNodeData.z;
  v_sourceNodeSize = sourceSize;
  v_targetNodeSize = targetSize;
  float charTextOffset = a_charMetrics.x;
  float charAdvance = a_charMetrics.y;
  float totalTextWidth = a_charMetrics.z;
  float positionMode = a_charMetrics.w;
  vec2 charSize = a_charDims.xy;
  vec2 charOffset = a_charDims.zw;
  float margin = a_labelParams.x;

  // -------------------------------------------------------------------------
  // Compute pixel-to-graph and label-size-to-graph conversions
  // -------------------------------------------------------------------------
  // This converts screen pixels to graph units such that N pixels on screen
  // becomes N pixels regardless of zoom level.
  // matrixScaleX is how much the matrix scales graph units to clip space
  float matrixScaleX = length(vec2(u_matrix[0][0], u_matrix[1][0]));
  float pixelToGraph = 2.0 / (matrixScaleX * u_resolution.x);
  // Label sizes are in pixels, and scaled ones follow the zoom.
  float zoomScale = `).concat(f?"u_zoomSizeRatio":"1.0",`;
  float sizeToGraph = pixelToGraph * zoomScale;

  // -------------------------------------------------------------------------
  // Step 1: Convert thickness to WebGL units
  // -------------------------------------------------------------------------
  float webGLThickness = thickness * u_correctionRatio / u_sizeRatio;

  // -------------------------------------------------------------------------
  // Step 2: Compute body bounds (truncated at node boundaries + extremities)
  // -------------------------------------------------------------------------
  vec4 edgeClamp = readFrameTexel(u_edgeFrameTexture, u_edgeFrameTextureWidth, edgeIdx);
  vec3 bodyBounds = computeEdgeLabelBodyBounds(
    edgeClamp.x, edgeClamp.y, edgeClamp.w,
    webGLThickness, headLengthRatio, tailLengthRatio
  );
  float bodyStartDist = bodyBounds.x;
  float bodyEndDist = bodyBounds.y;
  float bodyLength = bodyBounds.z;

  // -------------------------------------------------------------------------
  // Step 3: Compute font scale and text dimensions
  // -------------------------------------------------------------------------
  // fontScale is in screen pixels per atlas pixel
  float fontScale = baseFontSize / ATLAS_FONT_SIZE * zoomScale;
  float textWidthWebGL = totalTextWidth * fontScale * pixelToGraph;
  float charOffsetWebGL = charTextOffset * fontScale * pixelToGraph;
  float charAdvanceWebGL = charAdvance * fontScale * pixelToGraph;

  // Font scale varying for fragment shader gamma scaling.
  // Ratio of rendered font size to atlas font size \u2014 used to tighten the
  // anti-aliasing band for large labels so they stay sharp.
  v_fontScale = fontScale;

  // -------------------------------------------------------------------------
  // Step 4: Alpha modifier from how much of the label fits in the body
  // -------------------------------------------------------------------------
  float alphaModifier = computeEdgeLabelAlpha(bodyLength, textWidthWebGL);

  // -------------------------------------------------------------------------
  // Step 5: Compute character center offset (truncation check moved to after curvature adjustment)
  // -------------------------------------------------------------------------
  // Body center in arc distance
  float bodyCenterDist = (bodyStartDist + bodyEndDist) * 0.5;

  float centerT = queryPathTAtDistance(pathId, bodyCenterDist, source, target);
  float screenDir = computeEdgeLabelScreenDir(pathId, centerT, source, target, u_matrix);

  // Reversed labels lay their characters out from target to source
  float readingSign = `).concat(c?"screenDir":"1.0",`;

  // Character center position relative to label center (on centerline, before curvature adjustment)
  float charCenterOffset = readingSign * (charOffsetWebGL + charAdvanceWebGL * 0.5 - textWidthWebGL * 0.5);

  // -------------------------------------------------------------------------
  // Step 6: Compute perpendicular offset based on position mode
  // -------------------------------------------------------------------------
  // Position modes: 0=over, 1=above, 2=below, 3=auto
  // Needed early for curvature-adaptive character spacing in Step 7
  float halfThickness = webGLThickness * 0.5;
  float marginWebGL = margin * sizeToGraph;
  float halfTextHeight = baseFontSize * 0.35 * sizeToGraph;
  float perpOffset = computeEdgeLabelPerpOffset(
    positionMode, halfThickness, marginWebGL, halfTextHeight, readingSign, screenDir
  );

  // -------------------------------------------------------------------------
  // Step 7: Position character on path using offset path traversal
  // -------------------------------------------------------------------------
  // For "over" mode (perpOffset = 0), use simple centerline placement
  // For above/below modes, walk along the offset path to find correct position
  float charT;

  if (perpOffset == 0.0) {
    // Simple case: place on centerline
    float charArcDist = bodyCenterDist + charCenterOffset;
    charT = queryPathTAtDistance(pathId, charArcDist, source, target);
  } else {
    // Offset path traversal: walk along the offset curve to find character position
    // This ensures even character spacing regardless of curvature

    `).concat(h?`// -----------------------------------------------------------------------
    // Corner skip setup for step/taxi edges with above/below labels
    // -----------------------------------------------------------------------
    // At concave corners (inner side of the bend), characters would bunch up
    // because the offset path has near-zero arc length. We detect corner
    // crossings during the offset path traversal and add skip distance.

    // Get corner t values and concavity
    vec2 cornerTs = queryGetCornerTs(pathId, source, target);
    vec2 concavity = queryGetCornerConcavity(pathId, source, target, perpOffset);

    // Skip distance in graph units, proportional to on-screen font size
    float skipDistGraph = STEP_INNER_CORNER_SKIP_FACTOR * baseFontSize * sizeToGraph;

    // Corner t values for detecting crossings during traversal
    float corner1T = cornerTs.x;
    float corner2T = cornerTs.y;
    bool corner1IsConcave = concavity.x > 0.5;
    bool corner2IsConcave = concavity.y > 0.5;`:"",`

    // Target distance along offset path from center
    float targetOffsetDist = abs(charCenterOffset);

    // Handle center character (charCenterOffset \u2248 0) - no search needed
    if (targetOffsetDist < 0.0001) {
      charT = centerT;
    } else {
      vec2 centerPos = queryPathPosition(pathId, centerT, source, target);
      vec2 centerNormal = queryPathNormal(pathId, centerT, source, target);
      vec2 offsetCenter = centerPos + centerNormal * perpOffset;

      float searchDir = charCenterOffset > 0.0 ? 1.0 : -1.0;

      // Search bounds (t values for body start and end)
      float tBodyStart = queryPathTAtDistance(pathId, bodyStartDist, source, target);
      float tBodyEnd = queryPathTAtDistance(pathId, bodyEndDist, source, target);

      // Walk along offset path to find character position
      float accumDist = 0.0;
      vec2 prevOffsetPos = offsetCenter;
      float prevT = centerT;
      float foundT = centerT;

      // Search range depends on direction
      float tSearchEnd = searchDir > 0.0 ? tBodyEnd : tBodyStart;

      `).concat(h?`// Track which concave corners we've crossed to add skip distance
      bool crossedCorner1 = false;
      bool crossedCorner2 = false;
      float effectiveTargetDist = targetOffsetDist;`:"",`

      const int STEPS = 32;
      for (int i = 1; i <= STEPS; i++) {
        // Step along centerline t, from center toward target
        float stepT = centerT + searchDir * float(i) * abs(tSearchEnd - centerT) / float(STEPS);

        `).concat(h?`// Check for concave corner crossings and add skip distance
        // Corner 1 crossing check
        if (corner1IsConcave && !crossedCorner1) {
          bool crossingCorner1 = (searchDir > 0.0)
            ? (prevT < corner1T && stepT >= corner1T)
            : (prevT > corner1T && stepT <= corner1T);
          if (crossingCorner1) {
            crossedCorner1 = true;
            effectiveTargetDist += skipDistGraph;
          }
        }

        // Corner 2 crossing check
        if (corner2IsConcave && !crossedCorner2) {
          bool crossingCorner2 = (searchDir > 0.0)
            ? (prevT < corner2T && stepT >= corner2T)
            : (prevT > corner2T && stepT <= corner2T);
          if (crossingCorner2) {
            crossedCorner2 = true;
            effectiveTargetDist += skipDistGraph;
          }
        }`:"",`

        // Compute offset position at this t
        vec2 stepPos = queryPathPosition(pathId, stepT, source, target);
        vec2 stepNormal = queryPathNormal(pathId, stepT, source, target);
        vec2 offsetPos = stepPos + stepNormal * perpOffset;

        // Distance along offset path
        float segDist = length(offsetPos - prevOffsetPos);

        `).concat(h?`if (accumDist + segDist >= effectiveTargetDist) {
          // Interpolate within segment to find exact t
          float remaining = effectiveTargetDist - accumDist;
          float segT = remaining / max(segDist, 0.0001);
          foundT = mix(prevT, stepT, segT);
          break;
        }`:`if (accumDist + segDist >= targetOffsetDist) {
          // Interpolate within segment to find exact t
          float remaining = targetOffsetDist - accumDist;
          float segT = remaining / max(segDist, 0.0001);
          foundT = mix(prevT, stepT, segT);
          break;
        }`,`

        accumDist += segDist;
        prevOffsetPos = offsetPos;
        prevT = stepT;
        // Update foundT to last valid position in case loop exhausts without finding target
        foundT = stepT;
      }

      charT = foundT;
    }
  }

  // Get position and tangent at final character position
  vec2 pathPos = queryPathPosition(pathId, charT, source, target);
  vec2 tangent = queryPathTangent(pathId, charT, source, target);

  // Compute perpendicular direction (90 degrees from tangent)
  vec2 perpDir = vec2(-tangent.y, tangent.x);

  // Apply perpendicular offset to path position
  vec2 offsetPathPos = pathPos + perpDir * perpOffset;

  // -------------------------------------------------------------------------
  // Step 8: Build character quad
  // -------------------------------------------------------------------------
  // Character size in screen pixels
  vec2 charSizePixels = charSize * fontScale;

  // Character offset from origin to the atlas region's top-left corner.
  // bearingX/bearingY already include the SDF buffer.
  vec2 charOffsetPixels = charOffset * fontScale;

  // The character's local X offset from pathPos (which is at character center)
  float charLocalX = -charAdvance * 0.5 * fontScale;

  // Build quad position:
  // - Start at character origin (charLocalX on X axis, 0 on Y axis = baseline)
  // - Add bearing offset to get to atlas region corner
  // - Add quad corner * size to get vertex position
  vec2 quadPos;
  quadPos.x = charLocalX + charOffsetPixels.x + a_quadCorner.x * charSizePixels.x;
  // charOffset.y = -bearingY (negated), so -charOffsetPixels.y = bearingY * fontScale
  // (distance from baseline to atlas region top, positive = upward)
  // Quad corner (0,0) = bottom-left, (1,1) = top-right
  quadPos.y = -charOffsetPixels.y - charSizePixels.y * (1.0 - a_quadCorner.y);

  // Center vertically on the path by offsetting by half the visual text height
  // VERTICAL_CENTER_RATIO is the distance from baseline to visual center as a ratio of atlas font size
  float verticalCenterOffset = VERTICAL_CENTER_RATIO * ATLAS_FONT_SIZE * fontScale;
  quadPos.y -= verticalCenterOffset;

  // -------------------------------------------------------------------------
  // Step 9: Rotate quad to align with tangent
  // -------------------------------------------------------------------------
  // Rotation matrix from the reading direction
  // readingDir = (cos(angle), sin(angle)), so we can build rotation directly
  vec2 readingDir = tangent * readingSign;
  mat2 rotation = mat2(readingDir.x, readingDir.y, -readingDir.y, readingDir.x);

  // Convert pixel offset to WebGL units for rotation
  vec2 quadPosWebGL = quadPos * pixelToGraph;

  // Rotate around character center on path
  vec2 rotatedOffset = rotation * quadPosWebGL;

  // Final position in graph space (using offset path position for above/below modes)
  vec2 worldPos = offsetPathPos + rotatedOffset;

  // -------------------------------------------------------------------------
  // Step 10: Transform to clip space
  // -------------------------------------------------------------------------
  vec3 clipPos = u_matrix * vec3(worldPos, 1.0);
  gl_Position = vec4(clipPos.xy, 0.0, 1.0);

  // -------------------------------------------------------------------------
  // Step 11: Texture coordinates
  // -------------------------------------------------------------------------
  // Flip Y for texture coordinates (texture Y goes down, quad Y goes up)
  vec2 texCorner = vec2(a_quadCorner.x, 1.0 - a_quadCorner.y);
  v_texCoord = vec3((a_texCoords.xy + texCorner * a_texCoords.zw) / u_atlasSize, a_labelParams.y);

  // -------------------------------------------------------------------------
  // Step 12: Pass color, border color, and alpha modifier
  // -------------------------------------------------------------------------
  v_color = a_color;
  v_color.a *= bias;
`).concat(e?`  v_borderColor = a_borderColor;
  v_borderColor.a *= bias;
  v_positionMode = positionMode;`:"",`
  v_alphaModifier = alphaModifier;

  // -------------------------------------------------------------------------
  // Step 13: Compute edge fade for soft truncation
  // -------------------------------------------------------------------------
  // Convert fade width from pixels to WebGL units
  float fadeWidthWebGL = FADE_WIDTH_PIXELS * pixelToGraph;

  // Compute the arc position of THIS VERTEX (not just character center)
  // The quad extends from charCenter - advance/2 to charCenter + advance/2
  // a_quadCorner.x is 0 for left edge, 1 for right edge
  float vertexLocalOffset = readingSign * (a_quadCorner.x - 0.5) * charAdvanceWebGL;
  float vertexArcOffset = charCenterOffset + vertexLocalOffset;

  // Compute distance from body edges (positive = inside body, negative = outside)
  float halfBody = bodyLength * 0.5;
  float distFromStart = vertexArcOffset + halfBody;  // Distance from body start edge
  float distFromEnd = halfBody - vertexArcOffset;    // Distance from body end edge
  float distFromEdge = min(distFromStart, distFromEnd);

  // Compute fade: 0 = fully visible (deep inside body), 1 = fully faded (at body edge)
  // Fade goes from 0 (at 2*fadeWidth inside) to 1 (at body edge)
  // This ensures text is fully transparent before reaching extremities
  v_edgeFade = 1.0 - smoothstep(0.0, fadeWidthWebGL * 2.0, distFromEdge);
}
`);return g}function Yl(){var n=arguments.length>0&&arguments[0]!==void 0?arguments[0]:{},a=n.hasBorder,t=a===void 0?!1:a,e=`#version 300 es
precision highp float;

in vec3 v_texCoord;
in vec4 v_color;
`.concat(t?"in vec4 v_borderColor;":"",`
in float v_edgeFade;  // 0 = fully visible, 1 = fully faded
in float v_alphaModifier;  // 0-1 based on label visibility ratio
in float v_fontScale;  // Ratio of rendered font size to atlas font size
`).concat(t?"in float v_positionMode;  // Position mode (0=over, 1=above, 2=below, 3=auto)":"",`

uniform mediump sampler2DArray u_atlas;
uniform float u_gamma;
uniform float u_sdfBuffer;
uniform float u_pixelRatio;
`).concat(t?"uniform float u_borderWidth;  // Border width in SDF units (normalized)":"",`

// Fragment output (single target - picking handled via separate pass)
out vec4 fragColor;

void main() {
  #ifdef PICKING_MODE
    // Edge labels are not pickable - discard all fragments in picking mode
    fragColor = vec4(0.0);
    discard;
  #else
  // SDF stores normalized distance: 0.5 = on edge, >0.5 = inside glyph
  float sdfValue = texture(u_atlas, v_texCoord).a;

  // Edge threshold accounting for SDF buffer padding
  float edge = 1.0 - u_sdfBuffer;

  // Scale gamma inversely with font scale so small labels get a wider AA band
  // (smoother) and large labels get a tighter band (sharper).
  float aaWidth = u_gamma / (u_pixelRatio * v_fontScale);

  // Apply edge fade for soft truncation at body boundaries
  // Also apply visibility-based alpha modifier for short edge labels
  float edgeAlpha = (1.0 - v_edgeFade) * v_alphaModifier;

`).concat(t?`  // Fill alpha: fully opaque inside the glyph
  float fillAlpha = smoothstep(edge - aaWidth, edge + aaWidth, sdfValue);

  // Only apply border for "over" position mode (v_positionMode == 0.0)
  // Labels positioned above/below/auto don't overlap the edge line and don't need borders
  if (v_positionMode < 0.5) {
    // Border rendering: compute alpha for both fill and border regions
    // Border extends from (edge - borderWidth) to edge
    float borderEdge = edge - u_borderWidth;

    // Border alpha: opaque in the border region (between borderEdge and edge)
    float borderAlpha = smoothstep(borderEdge - aaWidth, borderEdge + aaWidth, sdfValue);

    // Composite: fill on top of border
    // Border is visible where borderAlpha > 0 but fillAlpha < 1
    vec3 borderColorPremult = v_borderColor.rgb * v_borderColor.a * borderAlpha * edgeAlpha;
    vec3 fillColorPremult = v_color.rgb * v_color.a * fillAlpha * edgeAlpha;

    // Blend fill over border (fill replaces border where fill is opaque)
    float finalBorderAlpha = borderAlpha * (1.0 - fillAlpha);
    vec3 finalColor = fillColorPremult + v_borderColor.rgb * v_borderColor.a * finalBorderAlpha * edgeAlpha;
    float finalAlpha = (v_color.a * fillAlpha + v_borderColor.a * finalBorderAlpha) * edgeAlpha;

    fragColor = vec4(finalColor, finalAlpha);
  } else {
    // No border for above/below/auto positions - simple text rendering
    float finalAlpha = v_color.a * fillAlpha * edgeAlpha;
    fragColor = vec4(v_color.rgb * finalAlpha, finalAlpha);
  }`:`  // Smooth transition from transparent to opaque at glyph edge
  float alpha = smoothstep(edge - aaWidth, edge + aaWidth, sdfValue);

  // Premultiplied alpha output
  float finalAlpha = v_color.a * alpha * edgeAlpha;
  fragColor = vec4(v_color.rgb * finalAlpha, finalAlpha);`,`
  #endif
}
`);return e}function Kl(n){var a=arguments.length>1&&arguments[1]!==void 0?arguments[1]:!1,t=arguments.length>2&&arguments[2]!==void 0?arguments[2]:"fixed",e=["u_matrix","u_sizeRatio","u_correctionRatio","u_pixelRatio","u_cameraAngle","u_sdfBufferPixels","u_resolution","u_atlasSize","u_atlas","u_gamma","u_sdfBuffer","u_nodeDataTexture","u_nodeDataTextureWidth","u_minNodeSize","u_edgeDataTexture","u_edgeDataTextureWidth","u_edgeFrameTexture","u_edgeFrameTextureWidth","u_edgeAttributeTexture","u_edgeAttributeTextureWidth","u_edgeAttributeTexelsPerEdge"];t==="scaled"&&e.push("u_zoomSizeRatio"),a&&e.push("u_borderWidth");var r=M(n),i;try{for(r.s();!(i=r.n()).done;){var o=i.value,s=M(o.uniforms),l;try{for(s.s();!(l=s.n()).done;){var u=l.value;e.includes(u.name)||e.push(u.name)}}catch(d){s.e(d)}finally{s.f()}}}catch(d){r.e(d)}finally{r.f()}return e}function ao(n){var a=n.hasBorder,t=a===void 0?!1:a,e=n.fontSizeMode,r=e===void 0?"fixed":e;return{vertexShader:ql(n),fragmentShader:Yl({hasBorder:t}),uniforms:Kl(n.paths,t,r)}}var Zl=new Map;function Ql(n){switch(n){case"over":return 0;case"above":return 1;case"below":return 2;case"auto":return 3;default:return 0}}function ro(n,a,t,e){var r=e.color,i=e.margin,o=e.textBorder,s=no(e),l=s.paths,u=s.fontSizeMode,d=s.minVisibilityThreshold,c=s.fullVisibilityThreshold,f=s.keepUpright,h=!!o,v=ao({paths:l,hasBorder:h,fontSizeMode:u,minVisibilityThreshold:d,fullVisibilityThreshold:c,keepUpright:f}),p=(function(m){function g(b,y,_){var x;q(this,g),x=ne(this,g,[b,y,_]),S(x,"atlasTexture",null),S(x,"atlasNeedsUpdate",!1),S(x,"refreshTimeout",null),S(x,"labelGlyphCache",new Map),S(x,"edgeAttributeTexture",null);var T=Ie();if(x.attributeLayout=me([].concat(V(l),[T])),x.attrDescriptors=Wn([].concat(V(l),[T]),x.attributeLayout),x.edgeAttributeTexture=new Bn(b,x.attributeLayout),x.packedAttributeData=new Float32Array(x.attributeLayout.floatsPerItem),x.atlasManager=new tt,x.gamma=.025,x.sdfBuffer=De.cutoff,x.atlasTexture=Wi(b),!x.atlasTexture)throw new Error("EdgeLabelProgram: failed to create atlas texture");x.atlasManager.on(tt.ATLAS_UPDATED_EVENT,function(){x.atlasNeedsUpdate=!0,x.refreshTimeout!==null&&clearTimeout(x.refreshTimeout),x.refreshTimeout=setTimeout(function(){x.refreshTimeout=null,x.renderer.refresh()},0)});var R={family:"sans-serif",weight:"normal",style:"normal"};return x.defaultFontKey=x.atlasManager.registerFont(R),x}return ae(g,m),Y(g,[{key:"getDefinition",value:function(){var y=WebGL2RenderingContext,_=y.FLOAT,x=y.UNSIGNED_BYTE,T=y.TRIANGLE_STRIP,R=new Set,E=[],C=M(l),D;try{for(C.s();!(D=C.n()).done;){var P=D.value,w=M(P.attributes),F;try{for(w.s();!(F=w.n()).done;){var A=F.value,L=A.name.startsWith("a_")?A.name:"a_".concat(A.name);R.has(L)||(R.add(L),E.push({name:L,size:A.size,type:A.type}))}}catch(I){w.e(I)}finally{w.f()}}}catch(I){C.e(I)}finally{C.f()}return{VERTICES:4,VERTEX_SHADER_SOURCE:v.vertexShader,FRAGMENT_SHADER_SOURCE:v.fragmentShader,METHOD:T,UNIFORMS:v.uniforms,ATTRIBUTES:[{name:"a_edgeIndex",size:1,type:_},{name:"a_edgeAttrIndex",size:1,type:_},{name:"a_baseFontSize",size:1,type:_},{name:"a_charMetrics",size:4,type:_},{name:"a_charDims",size:4,type:_},{name:"a_texCoords",size:4,type:_},{name:"a_labelParams",size:2,type:_},{name:"a_color",size:4,type:x,normalized:!0}].concat(V(h?[{name:"a_borderColor",size:4,type:x,normalized:!0}]:[]),V(E.filter(function(I){return!["a_curvature","curvature"].includes(I.name)}))),CONSTANT_ATTRIBUTES:[{name:"a_quadCorner",size:2,type:_}],CONSTANT_DATA:[[0,0],[1,0],[0,1],[1,1]]}}},{key:"prepareLabelGlyphs",value:function(y,_){if(_.hidden||!_.text){this.labelGlyphCache.delete(y);return}var x=_.text,T=_.fontKey||this.defaultFontKey;this.atlasManager.ensureGlyphs(x,T);var R=[],E=[],C=0,D=M(x),P;try{for(D.s();!(P=D.n()).done;){var w=P.value,F=w.codePointAt(0);if(F===void 0){R.push(void 0),E.push(C);continue}var A=this.atlasManager.getGlyph(F,T);R.push(A),E.push(C),A&&(C+=A.advance)}}catch(L){D.e(L)}finally{D.f()}this.labelGlyphCache.set(y,{glyphs:R,xOffsets:E,totalWidth:C})}},{key:"processCharacter",value:function(y,_,x,T){var R,E,C,D=this.floats,P=this.STRIDE,w=y*P,F=this.labelGlyphCache.get(_.parentKey);if(!F||!F.glyphs[T]){for(var A=0;A<P;A++)D[w+A]=0;return}var L=F.glyphs[T],I=F.xOffsets[T],k=g.labelColor,N=k&&K(k)==="object"&&"color"in k&&k.color?k.color:_.color,z=he(N),G=w;D[G++]=_.edgeIndex,D[G++]=(R=(E=this.edgeAttributeTexture)===null||E===void 0?void 0:E.getIndex(_.parentKey))!==null&&R!==void 0?R:0,D[G++]=_.size,D[G++]=I,D[G++]=L.advance,D[G++]=F.totalWidth,D[G++]=Ql(_.position),D[G++]=L.atlasWidth,D[G++]=L.atlasHeight,D[G++]=L.bearingX,D[G++]=-L.bearingY,D[G++]=L.atlasX,D[G++]=L.atlasY,D[G++]=L.atlasWidth,D[G++]=L.atlasHeight;var U=(C=g.labelMargin)!==null&&C!==void 0?C:_.margin;if(D[G++]=U,D[G++]=L.atlasIndex,D[G++]=z,h&&o){var H;typeof o.color=="string"?H=o.color:H=o.color.color||"#ffffff",D[G++]=he(H)}var Q=new Set,$=M(l),X;try{for($.s();!(X=$.n()).done;){var se=X.value,re=M(se.attributes),de;try{for(re.s();!(de=re.n()).done;){var Se=de.value,Ge=Se.name.startsWith("a_")?Se.name.slice(2):Se.name;if(Ge!=="curvature"&&!Q.has(Ge)){Q.add(Ge);for(var Me=0;Me<Se.size;Me++)D[G++]=0}}}catch(Ee){re.e(Ee)}finally{re.f()}}}catch(Ee){$.e(Ee)}finally{$.f()}}},{key:"processEdgeLabel",value:function(y,_,x){if(this.prepareLabelGlyphs(y,x),this.edgeAttributeTexture&&!x.hidden&&x.text){this.edgeAttributeTexture.allocate(y);var T=this.packedAttributeData;Un(this.attrDescriptors,x.edgeAttributes,T,"",Zl,0),this.edgeAttributeTexture.updateAllAttributes(y,T)}return ie(g,"processLabel",this,3)([y,_,x])}},{key:"updateAtlasTexture",value:function(){if(this.atlasNeedsUpdate){var y=this.atlasManager.getTextures();y.length===0||!this.atlasTexture||(Ui(this.normalProgram.gl,this.atlasTexture,y),this.atlasNeedsUpdate=!1)}}},{key:"setUniforms",value:function(y,_){var x=_.gl,T=_.uniformLocations,R=Ga(this.atlasManager.getTextures());if(x.uniformMatrix3fv(T.u_matrix,!1,y.matrix),x.uniform1f(T.u_sizeRatio,y.sizeRatio),x.uniform1f(T.u_correctionRatio,y.correctionRatio),x.uniform1f(T.u_pixelRatio,y.pixelRatio),x.uniform1f(T.u_cameraAngle,y.cameraAngle),x.uniform1f(T.u_sdfBufferPixels,De.buffer),x.uniform2f(T.u_resolution,y.width,y.height),x.uniform2f(T.u_atlasSize,R[0],R[1]),x.uniform1f(T.u_gamma,this.gamma),x.uniform1f(T.u_sdfBuffer,this.sdfBuffer),x.activeTexture(x.TEXTURE0),x.bindTexture(x.TEXTURE_2D_ARRAY,this.atlasTexture),x.uniform1i(T.u_atlas,0),T.u_nodeDataTexture!==void 0&&x.uniform1i(T.u_nodeDataTexture,y.nodeDataTextureUnit),T.u_nodeDataTextureWidth!==void 0&&x.uniform1i(T.u_nodeDataTextureWidth,y.nodeDataTextureWidth),T.u_minNodeSize!==void 0&&x.uniform1f(T.u_minNodeSize,y.minNodeSize*y.sizeRatio),T.u_edgeDataTexture!==void 0&&x.uniform1i(T.u_edgeDataTexture,y.edgeDataTextureUnit),T.u_edgeDataTextureWidth!==void 0&&x.uniform1i(T.u_edgeDataTextureWidth,y.edgeDataTextureWidth),T.u_edgeFrameTexture!==void 0&&x.uniform1i(T.u_edgeFrameTexture,y.edgeFrameTextureUnit),T.u_edgeFrameTextureWidth!==void 0&&x.uniform1i(T.u_edgeFrameTextureWidth,y.edgeFrameTextureWidth),h&&o&&T.u_borderWidth!==void 0){var E=o.width/De.buffer*this.sdfBuffer;x.uniform1f(T.u_borderWidth,E)}if(this.edgeAttributeTexture&&T.u_edgeAttributeTexture!==void 0&&(this.edgeAttributeTexture.bind(He),x.uniform1i(T.u_edgeAttributeTexture,He),x.uniform1i(T.u_edgeAttributeTextureWidth,this.edgeAttributeTexture.getTextureWidth()),x.uniform1i(T.u_edgeAttributeTexelsPerEdge,this.edgeAttributeTexture.getTexelsPerItem())),u==="scaled"&&T.u_zoomSizeRatio!==void 0){var C=this.renderer.getSetting("zoomToSizeRatioFunction"),D=1/C(y.zoomRatio);x.uniform1f(T.u_zoomSizeRatio,D)}}},{key:"renderProgram",value:function(y,_){this.updateAtlasTexture(),this.atlasManager.hasPendingGlyphs()&&(this.atlasManager.flush(),this.updateAtlasTexture()),this.edgeAttributeTexture&&this.edgeAttributeTexture.upload(),ie(g,"renderProgram",this,3)([y,_])}},{key:"registerFont",value:function(y){var _=arguments.length>1&&arguments[1]!==void 0?arguments[1]:"normal",x=arguments.length>2&&arguments[2]!==void 0?arguments[2]:"normal";return this.atlasManager.registerFont({family:y,weight:_,style:x})}},{key:"getAtlasManager",value:function(){return this.atlasManager}},{key:"ensureGlyphsReady",value:function(y,_){var x=_||this.defaultFontKey,T=M(y),R;try{for(T.s();!(R=T.n()).done;){var E=R.value;this.atlasManager.ensureGlyphs(E,x)}}catch(C){T.e(C)}finally{T.f()}this.atlasManager.flush()}},{key:"measureLabelAtlasWidth",value:function(y,_){var x=_||this.defaultFontKey;this.atlasManager.ensureGlyphs(y,x),this.atlasManager.hasPendingGlyphs()&&this.atlasManager.flush();var T=0,R=M(y),E;try{for(R.s();!(E=R.n()).done;){var C=E.value,D=C.codePointAt(0);if(D!==void 0){var P=this.atlasManager.getGlyph(D,x);P&&(T+=P.advance)}}}catch(w){R.e(w)}finally{R.f()}return T}},{key:"measureLabel",value:function(y,_,x){var T=this.measureLabelAtlasWidth(y,x),R=_/De.fontSize;return{width:T*R,height:_,textHeight:_}}},{key:"kill",value:function(){var y=this.normalProgram.gl;this.refreshTimeout!==null&&(clearTimeout(this.refreshTimeout),this.refreshTimeout=null),this.atlasTexture&&(y.deleteTexture(this.atlasTexture),this.atlasTexture=null),this.edgeAttributeTexture&&(this.edgeAttributeTexture.kill(),this.edgeAttributeTexture=null),this.atlasManager.destroy(),this.labelGlyphCache.clear(),ie(g,"kill",this,3)([])}}])})(za);return S(p,"labelColor",r),S(p,"labelMargin",i),new p(n,a,t)}function Jl(){var n=`
// No extremity - always returns positive (outside)
float extremity_none(vec2 uv, float lengthRatio, float widthRatio) {
  return 1.0;
}
`;return{name:"none",glsl:n,length:0,widthFactor:1,margin:0,uniforms:[],attributes:[]}}function Ua(n,a,t,e,r,i,o){var s,l,u=Ki(e),d=u.paths,c=u.layers,f=u.defaultHead,h=u.defaultTail,v=[Jl()].concat(V(u.extremities)),p={},m={};d.forEach(function(w,F){return p[w.name]=F}),v.forEach(function(w,F){return m[w.name]=F});var g=(s=m[f])!==null&&s!==void 0?s:0,b=(l=m[h])!==null&&l!==void 0?l:0,y=null,_=me([].concat(V(d),V(c))),x=(function(w){function F(A,L,I){var k;q(this,F),y||(y=Ca({paths:d,extremities:v,layers:c,antialias:r})),k=ne(this,F,[A,L,I]),S(k,"layerLifecycles",new Map),S(k,"needsShaderRegeneration",!1),S(k,"edgeAttributeTexture",null),S(k,"layout",_),S(k,"attrDescriptors",[]),S(k,"lifecycleIndexOffset",d.length),k._pickingBuffer=L,k.edgeAttributeTexture=new Bn(A,k.layout),k.packedAttributeData=new Float32Array(k.layout.floatsPerItem),c.forEach(function(z,G){if(z.lifecycle){var U={gl:A,renderer:{refresh:function(){return I.refresh()}},getUniformLocation:function(Q){return A.getUniformLocation(k.normalProgram.program,Q)},requestShaderRegeneration:function(){k.needsShaderRegeneration=!0},requestRefresh:function(){I.refresh()}};k.layerLifecycles.set(G,z.lifecycle(U))}}),k.layerLifecycles.forEach(function(z){var G;return(G=z.init)===null||G===void 0?void 0:G.call(z)});var N=new Map;return k.layerLifecycles.forEach(function(z,G){z.getAttributeData&&N.set(d.length+G,z)}),k.attrDescriptors=Wn([].concat(V(d),V(c)),k.layout,N),k}return ae(F,w),Y(F,[{key:"getAttributeTexture",value:function(){return this.edgeAttributeTexture}},{key:"resolveEdgeIds",value:function(L,I,k){var N=L,z=0,G=g,U=b,H=I?N.selfLoopPath:k&&N.parallelPath?N.parallelPath:N.path;H&&p[H]!==void 0&&(z=p[H]),N.head&&N.head!=="none"&&m[N.head]!==void 0&&(G=m[N.head]),N.tail&&N.tail!=="none"&&m[N.tail]!==void 0&&(U=m[N.tail]);var Q=v[G],$=v[U];return{pathId:z,headId:G,tailId:U,headLengthRatio:Ae(Q.length)?0:Q.length,tailLengthRatio:Ae($.length)?0:$.length}}},{key:"getDefinition",value:function(){var L=WebGL2RenderingContext,I=L.TRIANGLE_STRIP,k=I,N=y;return{VERTICES:N.verticesPerEdge,VERTEX_SHADER_SOURCE:N.vertexShader,FRAGMENT_SHADER_SOURCE:N.fragmentShader,METHOD:k,UNIFORMS:N.uniforms,ATTRIBUTES:N.attributes,CONSTANT_ATTRIBUTES:N.constantAttributes,CONSTANT_DATA:N.constantData}}},{key:"maybeRegenerateShaders",value:function(){var L=this;if(this.needsShaderRegeneration){this.needsShaderRegeneration=!1;var I=c.map(function(Q,$){var X=L.layerLifecycles.get($);return X!=null&&X.regenerate?X.regenerate():Q});y=Ca({paths:d,extremities:v,layers:I,antialias:this.renderer.getSetting("antialiasEdges")});var k=this.normalProgram.gl,N=this.normalProgram,z=N.program,G=N.buffer,U=N.vertexShader,H=N.fragmentShader;k.deleteProgram(z),k.deleteBuffer(G),k.deleteShader(U),k.deleteShader(H),this.normalProgram=this.getProgramInfo("normal",k,y.vertexShader,y.fragmentShader,this._pickingBuffer)}}},{key:"process",value:function(L,I,k,N,z,G){var U=I*this.STRIDE;if(z.visibility==="hidden"||k.visibility==="hidden"||N.visibility==="hidden"){for(var H=U+this.STRIDE;U<H;U++)this.floats[U]=0;this.floats[I*this.STRIDE]=Li;return}this.processVisibleItem(Ke(L),U,k,N,z,G)}},{key:"processVisibleItem",value:function(L,I,k,N,z,G){var U,H=this.floats,Q=this.ints;H[I++]=G,H[I++]=he(z.color),Q[I++]=L,H[I++]=(U=z.opacity)!==null&&U!==void 0?U:1;var $=this.packedAttributeData;Un(this.attrDescriptors,z,$,z.color,this.layerLifecycles,this.lifecycleIndexOffset),this.edgeAttributeTexture.updateAllAttributesAtRow(G,$)}},{key:"setUniforms",value:function(L,I){var k=this,N=I.gl,z=I.uniformLocations;z.u_matrix&&N.uniformMatrix3fv(z.u_matrix,!1,L.matrix),z.u_sizeRatio&&N.uniform1f(z.u_sizeRatio,L.sizeRatio),z.u_correctionRatio&&N.uniform1f(z.u_correctionRatio,L.correctionRatio),z.u_zoomRatio&&N.uniform1f(z.u_zoomRatio,L.zoomRatio),z.u_pixelRatio&&N.uniform1f(z.u_pixelRatio,L.pixelRatio),z.u_cameraAngle&&N.uniform1f(z.u_cameraAngle,L.cameraAngle),z.u_feather&&N.uniform1f(z.u_feather,L.antiAliasingFeather),z.u_minEdgeThickness&&N.uniform1f(z.u_minEdgeThickness,L.minEdgeThickness),z.u_pickingPadding&&N.uniform1f(z.u_pickingPadding,L.edgePickingPadding),z.u_nodeDataTexture&&N.uniform1i(z.u_nodeDataTexture,L.nodeDataTextureUnit),z.u_nodeDataTextureWidth&&N.uniform1i(z.u_nodeDataTextureWidth,L.nodeDataTextureWidth),z.u_minNodeSize&&N.uniform1f(z.u_minNodeSize,L.minNodeSize*L.sizeRatio),z.u_edgeDataTexture&&N.uniform1i(z.u_edgeDataTexture,L.edgeDataTextureUnit),z.u_edgeDataTextureWidth&&N.uniform1i(z.u_edgeDataTextureWidth,L.edgeDataTextureWidth),z.u_edgeFrameTexture&&N.uniform1i(z.u_edgeFrameTexture,L.edgeFrameTextureUnit),z.u_edgeFrameTextureWidth&&N.uniform1i(z.u_edgeFrameTextureWidth,L.edgeFrameTextureWidth),this.edgeAttributeTexture&&this.layout.floatsPerItem>0&&(this.edgeAttributeTexture.bind(He),z.u_edgeAttributeTexture&&N.uniform1i(z.u_edgeAttributeTexture,He),z.u_edgeAttributeTextureWidth&&N.uniform1i(z.u_edgeAttributeTextureWidth,this.edgeAttributeTexture.getTextureWidth()),z.u_edgeAttributeTexelsPerEdge&&N.uniform1i(z.u_edgeAttributeTexelsPerEdge,this.edgeAttributeTexture.getTexelsPerItem()));var G=new Set;d.forEach(function(U){U.uniforms.forEach(function(H){G.has(H.name)||(G.add(H.name),k.setTypedUniform(H,I))})}),v.forEach(function(U){U.uniforms.forEach(function(H){G.has(H.name)||(G.add(H.name),k.setTypedUniform(H,I))})}),c.forEach(function(U){U.uniforms.forEach(function(H){G.has(H.name)||(G.add(H.name),k.setTypedUniform(H,I))})})}},{key:"render",value:function(L,I,k){this.maybeRegenerateShaders(),ie(F,"render",this,3)([L,I,k])}},{key:"renderProgram",value:function(L,I){this.layerLifecycles.forEach(function(k){var N;return(N=k.beforeRender)===null||N===void 0?void 0:N.call(k)}),ie(F,"renderProgram",this,3)([L,I])}},{key:"uploadAttributeTexture",value:function(){this.edgeAttributeTexture&&this.layout.floatsPerItem>0&&this.edgeAttributeTexture.upload()}},{key:"kill",value:function(){this.layerLifecycles.forEach(function(L){var I;return(I=L.kill)===null||I===void 0?void 0:I.call(L)}),this.edgeAttributeTexture&&(this.edgeAttributeTexture.kill(),this.edgeAttributeTexture=null),ie(F,"kill",this,3)([])}}])})(Ve),T=v[g],R=v[b],E=O({paths:d,headLengthRatio:Ae(T.length)?0:T.length,tailLengthRatio:Ae(R.length)?0:R.length},e.label),C=no(E),D=function(){return{labelProgram:ro(n,null,t,E),labelBackgroundProgram:to(n,a,t,{shaderConfig:C})}},P=new Qi(n,{paths:d,extremities:v,layers:c,nodeShapes:i,nodeLayers:o});return{edgeProgram:new x(n,null,t),createLabelPrograms:D,framePass:P}}function eu(n){return K(n)==="object"&&"uniforms"in n&&Array.isArray(n.uniforms)}function tu(n){return K(n)==="object"&&"uniforms"in n&&"attributes"in n&&"glsl"in n}function nu(n){return K(n)==="object"&&"uniforms"in n&&"attributes"in n&&"segments"in n}function au(n){return K(n)==="object"&&"uniforms"in n&&"attributes"in n&&"length"in n}function ru(n){return K(n)==="object"&&"uniforms"in n&&"attributes"in n&&"glsl"in n}function iu(n){return K(n)==="object"&&"glsl"in n&&"name"in n&&!("uniforms"in n)}function ou(n){return K(n)==="object"&&"glsl"in n&&"name"in n&&!("uniforms"in n)}function su(n){return K(n)==="object"&&"glsl"in n&&"name"in n&&!("uniforms"in n)}function lu(n){if(eu(n))return n;if(iu(n))return{name:n.name,glsl:n.glsl,inradiusFactor:n.inradiusFactor,uniforms:[]};throw new Error("Invalid node shape specification: ".concat(JSON.stringify(n)))}function uu(n){if(tu(n))return n;if(Ir(n))return{name:n.name,glsl:n.glsl,uniforms:[],attributes:[]};throw new Error("Invalid node layer specification: ".concat(JSON.stringify(n)))}function du(n){if(nu(n))return n;if(ou(n))return{name:n.name,glsl:n.glsl,segments:n.segments,uniforms:[],attributes:[]};throw new Error("Invalid edge path specification: ".concat(JSON.stringify(n)))}function cu(n){if(ru(n))return n;if(Nr(n))return{name:n.name,glsl:n.glsl,uniforms:[],attributes:[]};throw new Error("Invalid edge layer specification: ".concat(JSON.stringify(n)))}function hu(n){if(au(n))return n;if(su(n))return{name:n.name,glsl:n.glsl,length:n.length,widthFactor:n.widthFactor,margin:0,uniforms:[],attributes:[]};throw new Error("Invalid edge extremity specification: ".concat(JSON.stringify(n)))}function io(n){var a,t,e=(a=n?.shapes)!==null&&a!==void 0?a:Ft.shapes,r=(t=n?.layers)!==null&&t!==void 0?t:Ft.layers,i=e.map(lu),o=r.map(uu);if(i.length===0)throw new Error("At least one node shape must be specified.");if(o.length===0)throw new Error("At least one node layer must be specified.");return{shapes:i,layers:o}}function fu(n){var a,t,e,r=(a=n?.paths)!==null&&a!==void 0?a:ct.paths,i=(t=n?.extremities)!==null&&t!==void 0?t:ct.extremities,o=(e=n?.layers)!==null&&e!==void 0?e:ct.layers,s=r.map(du),l=i.map(hu).filter(function(d){return d!==null}),u=o.map(cu);if(s.length===0)throw new Error("At least one edge path must be specified.");if(u.length===0)throw new Error("At least one edge layer must be specified.");return{paths:s,extremities:l,layers:u}}function oo(n,a){var t={},e=M(n),r;try{for(e.s();!(r=e.n()).done;){var i=r.value;i.variables&&Object.assign(t,i.variables)}}catch(o){e.e(o)}finally{e.f()}return Object.assign(t,a||{}),t}function so(n,a,t,e,r){var i=io(e),o=i.shapes,s=i.layers,l=oo(o,e?.variables),u=Oa(n,a,t,{shapes:o,layers:s,label:e?.label,backdrop:e?.backdrop,labelAttachments:e?.labelAttachments},r);return O(O({},u),{},{variables:l})}function lo(n,a,t,e,r,i){var o=fu(e),s=o.paths,l=o.extremities,u=o.layers,d=io(i),c=d.shapes,f=d.layers,h=oo(s,e?.variables),v=Ua(n,a,t,{paths:s,extremities:l,layers:u,defaultHead:e?.defaultHead,defaultTail:e?.defaultTail,label:e?.label},r,c,f);return O(O({},v),{},{variables:h,paths:s})}var gu=2;function uo(n,a,t){var e=arguments.length>3&&arguments[3]!==void 0?arguments[3]:gu,r=a.canvas,i=r.width,o=r.height,s=t.x,l=t.y,u=t.rowHeight,d=t.maxRowWidth,c={},f=[],h=M(n),v;try{for(h.s();!(v=h.n()).done;){var p=v.value,m=p.width+e,g=p.height+e,b=s+m>i,y=b?l+u:l;if(m>i||y+g>o){f.push(p);continue}b&&(d=Math.max(d,s),s=0,l+=u,u=g),p.draw(a,s,l),c[p.key]={x:s,y:l,width:p.width,height:p.height},s+=m,u=Math.max(u,g)}}catch(_){h.e(_)}finally{h.f()}return d=Math.max(d,s),{atlas:c,cursor:{x:s,y:l,rowHeight:u,maxRowWidth:d},remaining:f}}function fe(n,a,t,e){var r=Object.defineProperty;try{r({},"",{})}catch{r=0}fe=function(i,o,s,l){function u(d,c){fe(i,d,function(f){return this._invoke(d,c,f)})}o?r?r(i,o,{value:s,enumerable:!l,configurable:!l,writable:!l}):i[o]=s:(u("next",0),u("throw",1),u("return",2))},fe(n,a,t,e)}function ge(){var n,a,t=typeof Symbol=="function"?Symbol:{},e=t.iterator||"@@iterator",r=t.toStringTag||"@@toStringTag";function i(h,v,p,m){var g=v&&v.prototype instanceof s?v:s,b=Object.create(g.prototype);return fe(b,"_invoke",(function(y,_,x){var T,R,E,C=0,D=x||[],P=!1,w={p:0,n:0,v:n,a:F,f:F.bind(n,4),d:function(A,L){return T=A,R=0,E=n,w.n=L,o}};function F(A,L){for(R=A,E=L,a=0;!P&&C&&!I&&a<D.length;a++){var I,k=D[a],N=w.p,z=k[2];A>3?(I=z===L)&&(E=k[(R=k[4])?5:(R=3,3)],k[4]=k[5]=n):k[0]<=N&&((I=A<2&&N<k[1])?(R=0,w.v=L,w.n=k[1]):N<z&&(I=A<3||k[0]>L||L>z)&&(k[4]=A,k[5]=L,w.n=z,R=0))}if(I||A>1)return o;throw P=!0,L}return function(A,L,I){if(C>1)throw TypeError("Generator is already running");for(P&&L===1&&F(L,I),R=L,E=I;(a=R<2?n:E)||!P;){T||(R?(R>1&&(w.n=R<3?-1:E),F(R,E)):w.v=E);try{if(C=2,T){if(R||(A="next"),a=T[A]){if(!(a=a.call(T,E)))throw TypeError("iterator result is not an object");if(!a.done)return a;E=a.value,R<2&&(R=0)}else R===1&&(a=T.return)&&a.call(T),R<2&&(E=TypeError("The iterator does not provide a '"+A+"' method"),R=1);T=n}else if((a=(P=w.n<0)?E:y.call(_,w))!==o)break}catch(k){T=n,R=1,E=k}finally{C=1}}return{value:a,done:P}}})(h,p,m),!0),b}var o={};function s(){}function l(){}function u(){}a=Object.getPrototypeOf;var d=[][e]?a(a([][e]())):(fe(a={},e,function(){return this}),a),c=u.prototype=s.prototype=Object.create(d);function f(h){return Object.setPrototypeOf?Object.setPrototypeOf(h,u):(h.__proto__=u,fe(h,r,"GeneratorFunction")),h.prototype=Object.create(c),h}return l.prototype=u,fe(c,"constructor",u),fe(u,"constructor",l),l.displayName="GeneratorFunction",fe(u,r,"GeneratorFunction"),fe(c),fe(c,r,"Generator"),fe(c,e,function(){return this}),fe(c,"toString",function(){return"[object Generator]"}),(ge=function(){return{w:i,m:f}})()}function co(n,a,t,e,r,i,o){try{var s=n[i](o),l=s.value}catch(u){return void t(u)}s.done?a(l):Promise.resolve(l).then(e,r)}function xt(n){return function(){var a=this,t=arguments;return new Promise(function(e,r){var i=n.apply(a,t);function o(l){co(i,e,r,o,s,"next",l)}function s(l){co(i,e,r,o,s,"throw",l)}o(void 0)})}}var $n=new Map,ho=!1;function vu(n){return new Promise(function(a,t){var e=new FileReader;e.onload=function(){return a(e.result)},e.onerror=t,e.readAsDataURL(n)})}function pu(n){if(!$n.has(n)){var a=fetch(n).then(function(t){return t.blob()}).then(vu).catch(function(){return $n.delete(n),null});$n.set(n,a)}return $n.get(n)}function mu(n){return Ha.apply(this,arguments)}function Ha(){return Ha=xt(ge().m(function n(a){var t,e,r;return ge().w(function(i){for(;;)switch(i.n){case 0:return t=document.createElement("div"),t.innerHTML=a,e=Array.from(t.querySelectorAll("img[src]")),r=e.filter(function(o){return!o.getAttribute("src").startsWith("data:")}),i.n=1,Promise.all(r.map((function(){var o=xt(ge().m(function s(l){var u;return ge().w(function(d){for(;;)switch(d.n){case 0:return d.n=1,pu(l.getAttribute("src"));case 1:u=d.v,u&&l.setAttribute("src",u);case 2:return d.a(2)}},s)}));return function(s){return o.apply(this,arguments)}})()));case 1:return i.a(2,t.innerHTML)}},n)})),Ha.apply(this,arguments)}function fo(n){return $a.apply(this,arguments)}function $a(){return $a=xt(ge().m(function n(a){var t,e,r,i,o,s,l,u,d,c,f,h,v,p=arguments;return ge().w(function(m){for(;;)switch(m.n){case 0:if(t=p.length>1&&p[1]!==void 0?p[1]:1,e=a instanceof SVGElement?new XMLSerializer().serializeToString(a):a,r=new DOMParser,i=r.parseFromString(e,"image/svg+xml"),o=i.querySelector("svg"),o){m.n=1;break}return m.a(2,null);case 1:if(s=parseFloat(o.getAttribute("width")||""),l=parseFloat(o.getAttribute("height")||""),(!(s>0)||!(l>0))&&(u=o.getAttribute("viewBox"),u&&(d=u.trim().split(/[\s,]+/),s=parseFloat(d[2]),l=parseFloat(d[3]))),!(!(s>0)||!(l>0))){m.n=2;break}return console.warn("Sigma: SVG label attachment has no parseable dimensions \u2014 skipped."),m.a(2,null);case 2:return c=Math.ceil(s*t),f=Math.ceil(l*t),h=new Blob([e],{type:"image/svg+xml"}),v=URL.createObjectURL(h),m.a(2,new Promise(function(g){var b=new Image;b.onload=function(){var y=document.createElement("canvas");y.width=c,y.height=f,y.getContext("2d").drawImage(b,0,0,c,f),URL.revokeObjectURL(v);try{y.getContext("2d").getImageData(0,0,1,1)}catch(_){if(_ instanceof DOMException&&_.name==="SecurityError"){ho||(ho=!0,console.warn('Sigma: A label attachment was skipped because the rendered canvas is tainted. SVG with <foreignObject> (used by the "html" attachment type) is blocked in Chromium and Safari. Use type: "canvas" with Canvas 2D rendering instead.')),g(null);return}throw _}g(y)},b.onerror=function(){URL.revokeObjectURL(v),g(null)},b.src=v}))}},n)})),$a.apply(this,arguments)}function bu(n,a){var t=document.createElement("div");t.style.cssText="position:fixed;left:-99999px;top:0;visibility:hidden;width:max-content;height:max-content",t.innerHTML=(a?"<style>".concat(a,"</style>"):"")+n,document.body.appendChild(t);var e=t.getBoundingClientRect(),r=e.width,i=e.height;return document.body.removeChild(t),{width:Math.ceil(r),height:Math.ceil(i)}}function yu(n,a,t,e){return Va.apply(this,arguments)}function Va(){return Va=xt(ge().m(function n(a,t,e,r){var i,o,s,l,u,d,c,f,h=arguments;return ge().w(function(v){for(;;)switch(v.n){case 0:return i=h.length>4&&h[4]!==void 0?h[4]:1,o=a instanceof HTMLElement?a.outerHTML:a,v.n=1,mu(o);case 1:return s=v.v,(e==null||r==null)&&(l=bu(s,t),e=e??l.width,r=r??l.height),u=Math.ceil(e*i),d=Math.ceil(r*i),c=t?"<style>".concat(t,"</style>"):"",f='<svg xmlns="http://www.w3.org/2000/svg" '+'width="'.concat(u,'" height="').concat(d,'" viewBox="0 0 ').concat(e," ").concat(r,'">')+'<foreignObject width="'.concat(e,'" height="').concat(r,'">')+'<body xmlns="http://www.w3.org/1999/xhtml" style="margin:0;padding:0">'.concat(c).concat(s,"</body>")+"</foreignObject></svg>",v.a(2,fo(f,1))}},n)})),Va.apply(this,arguments)}function xu(n){return ja.apply(this,arguments)}function ja(){return ja=xt(ge().m(function n(a){var t,e=arguments,r;return ge().w(function(i){for(;;)switch(i.n){case 0:t=e.length>1&&e[1]!==void 0?e[1]:1,r=a.type,i.n=r==="canvas"?1:r==="svg"?2:r==="html"?3:4;break;case 1:return i.a(2,a.canvas);case 2:return i.a(2,fo(a.svg,t));case 3:return i.a(2,yu(a.html,a.css,a.width,a.height,t));case 4:return i.a(2)}},n)})),ja.apply(this,arguments)}var yt=2048,go=(function(){function n(a,t,e){q(this,n),S(this,"cache",new Map),S(this,"pending",new Set),S(this,"atlas",{}),S(this,"glTexture",null),S(this,"dirty",!0),this.gl=a,this.renderers=t,this.scheduleRender=e,this.packCanvas=document.createElement("canvas"),this.packCanvas.width=yt,this.packCanvas.height=yt,this.packCtx=this.packCanvas.getContext("2d")}return Y(n,[{key:"renderAttachment",value:function(t,e,r){var i=this,o="".concat(t,":").concat(e);if(!(this.cache.has(o)||this.pending.has(o))){var s=this.renderers[e];if(s){var l=s(r);if(l){this.pending.add(o);var u=r.pixelRatio;Promise.resolve(l).then((function(){var d=xt(ge().m(function c(f){var h;return ge().w(function(v){for(;;)switch(v.n){case 0:if(i.pending.has(o)){v.n=1;break}return v.a(2);case 1:if(i.pending.delete(o),f){v.n=2;break}return v.a(2);case 2:return v.n=3,xu(f,u);case 3:if(h=v.v,!(!h||h.width===0||h.height===0)){v.n=4;break}return v.a(2);case 4:i.cache.set(o,{image:h,width:h.width,height:h.height}),i.dirty=!0,i.scheduleRender();case 5:return v.a(2)}},c)}));return function(c){return d.apply(this,arguments)}})())}}}}},{key:"regenerateAtlas",value:function(){if(this.dirty){this.dirty=!1;var t=[];if(this.cache.forEach(function(u,d){t.push({key:d,width:u.width,height:u.height,draw:function(f,h,v){f.drawImage(u.image,h,v)}})}),t.length===0){this.atlas={},this.deleteGLTexture();return}var e={x:0,y:0,rowHeight:0,maxRowWidth:0};this.packCtx.clearRect(0,0,yt,yt);var r=uo(t,this.packCtx,e),i=r.atlas,o=r.remaining;this.atlas=i,o.length>0&&console.warn("Sigma: ".concat(o.length," label attachment(s) could not fit in the ").concat(yt,"x").concat(yt," atlas and will not be rendered.")),this.deleteGLTexture();var s=this.gl,l=s.createTexture();s.activeTexture(s.TEXTURE0+Bt),s.bindTexture(s.TEXTURE_2D,l),s.pixelStorei(s.UNPACK_PREMULTIPLY_ALPHA_WEBGL,!0),s.texImage2D(s.TEXTURE_2D,0,s.RGBA,s.RGBA,s.UNSIGNED_BYTE,this.packCanvas),s.pixelStorei(s.UNPACK_PREMULTIPLY_ALPHA_WEBGL,!1),s.texParameteri(s.TEXTURE_2D,s.TEXTURE_MIN_FILTER,s.LINEAR),s.texParameteri(s.TEXTURE_2D,s.TEXTURE_MAG_FILTER,s.LINEAR),s.texParameteri(s.TEXTURE_2D,s.TEXTURE_WRAP_S,s.CLAMP_TO_EDGE),s.texParameteri(s.TEXTURE_2D,s.TEXTURE_WRAP_T,s.CLAMP_TO_EDGE),this.glTexture=l}}},{key:"bindTexture",value:function(t){if(this.glTexture){var e=this.gl;e.activeTexture(e.TEXTURE0+t),e.bindTexture(e.TEXTURE_2D,this.glTexture)}}},{key:"getEntry",value:function(t,e){var r="".concat(t,":").concat(e);return this.atlas[r]||null}},{key:"invalidateNode",value:function(t){var e="".concat(t,":"),r=M(this.cache.keys()),i;try{for(r.s();!(i=r.n()).done;){var o=i.value;o.startsWith(e)&&(this.cache.delete(o),this.dirty=!0)}}catch(d){r.e(d)}finally{r.f()}var s=M(this.pending),l;try{for(s.s();!(l=s.n()).done;){var u=l.value;u.startsWith(e)&&this.pending.delete(u)}}catch(d){s.e(d)}finally{s.f()}}},{key:"restore",value:function(){this.glTexture=null,this.dirty=!0}},{key:"clear",value:function(){this.cache.clear(),this.pending.clear(),this.atlas={},this.dirty=!0,this.deleteGLTexture()}},{key:"kill",value:function(){this.clear(),this.packCanvas=null,this.packCtx=null,this.gl=null}},{key:"deleteGLTexture",value:function(){this.glTexture&&(this.gl.deleteTexture(this.glTexture),this.glTexture=null)}}])})(),vo=(function(){function n(a){q(this,n),S(this,"buckets",new Map),S(this,"keyDepth",new Map);var t=M(a),e;try{for(t.s();!(e=t.n()).done;){var r=e.value;this.buckets.set(r,new Set)}}catch(i){t.e(i)}finally{t.f()}}return Y(n,[{key:"has",value:function(t){return this.keyDepth.has(t)}},{key:"getBucket",value:function(t){return this.buckets.get(t)}},{key:"set",value:function(t,e){var r,i=this.keyDepth.get(t);if(i!==e){var o=this.buckets.get(e);if(!o)throw new Error('Sigma: "'.concat(e,'" is not a declared depth layer'));i!==void 0&&((r=this.buckets.get(i))===null||r===void 0||r.delete(t)),o.add(t),this.keyDepth.set(t,e)}}},{key:"remove",value:function(t){var e=this.keyDepth.get(t);e!==void 0&&(this.buckets.get(e).delete(t),this.keyDepth.delete(t))}},{key:"clearAll",value:function(){var t=M(this.buckets.values()),e;try{for(t.s();!(e=t.n()).done;){var r=e.value;r.clear()}}catch(i){t.e(i)}finally{t.f()}this.keyDepth.clear()}},{key:"getSorted",value:function(t,e){var r=this.buckets.get(t);if(!r||r.size===0)return[];for(var i=V(r),o=!1,s=e(i[0]),l=1,u=i.length;l<u;l++)if(e(i[l])!==s){o=!0;break}return o&&i.sort(function(d,c){return e(d)-e(c)}),i}}])})(),po=(function(n){function a(t,e){return q(this,a),ne(this,a,[t,2,e])}return ae(a,n),Y(a,[{key:"updateNode",value:function(e,r,i,o,s,l,u,d){var c=this.indexMap.get(e);if(c===void 0)throw new Error('Node "'.concat(e,'" not allocated in NodeDataTexture'));var f=ke(d),h=Z(f,4),v=h[0],p=h[1],m=h[2],g=h[3],b=c*2*4;this.data[b]=r,this.data[b+1]=i,this.data[b+2]=o,this.data[b+3]=s,this.data[b+4]=l,this.data[b+5]=u,this.data[b+6]=v*65536+p*256+m,this.data[b+7]=g/255,this.markDirty(c)}}])})(Ot),_u=1024,Tu=1.5,Xa=(function(){function n(a,t){var e;if(q(this,n),S(this,"texture",null),S(this,"framebuffer",null),!a.getExtension("EXT_color_buffer_float"))throw new Error("sigma: EXT_color_buffer_float is required for label/edge placement but is unavailable in this WebGL2 context.");this.gl=a,this.maxTextureSize=a.getParameter(a.MAX_TEXTURE_SIZE),this.channels=t.channels,this.capacity=this.roundUpToPowerOfTwo((e=t.initialCapacity)!==null&&e!==void 0?e:_u);var r=this.computeDimensions(this.capacity);this.textureWidth=r.width,this.textureHeight=r.height,this.create()}return Y(n,[{key:"roundUpToPowerOfTwo",value:function(t){return Math.pow(2,Math.ceil(Math.log2(Math.max(1,t))))}},{key:"computeDimensions",value:function(t){var e=Math.min(t,this.maxTextureSize),r=Math.ceil(t/e);return{width:e,height:r}}},{key:"create",value:function(){var t=this.gl,e=this.channels===1?t.R32F:t.RGBA32F,r=this.channels===1?t.RED:t.RGBA;if(this.texture=t.createTexture(),t.activeTexture(t.TEXTURE0),t.bindTexture(t.TEXTURE_2D,this.texture),t.texImage2D(t.TEXTURE_2D,0,e,this.textureWidth,this.textureHeight,0,r,t.FLOAT,null),t.texParameteri(t.TEXTURE_2D,t.TEXTURE_MIN_FILTER,t.NEAREST),t.texParameteri(t.TEXTURE_2D,t.TEXTURE_MAG_FILTER,t.NEAREST),t.texParameteri(t.TEXTURE_2D,t.TEXTURE_WRAP_S,t.CLAMP_TO_EDGE),t.texParameteri(t.TEXTURE_2D,t.TEXTURE_WRAP_T,t.CLAMP_TO_EDGE),this.framebuffer=t.createFramebuffer(),t.bindFramebuffer(t.FRAMEBUFFER,this.framebuffer),t.framebufferTexture2D(t.FRAMEBUFFER,t.COLOR_ATTACHMENT0,t.TEXTURE_2D,this.texture,0),t.checkFramebufferStatus(t.FRAMEBUFFER)!==t.FRAMEBUFFER_COMPLETE)throw new Error("sigma: float framebuffer for frame-pass placement is incomplete.");t.bindFramebuffer(t.FRAMEBUFFER,null),t.bindTexture(t.TEXTURE_2D,null)}},{key:"ensureCapacity",value:function(t){if(!(t<=this.capacity)){var e=this.gl;this.capacity=this.roundUpToPowerOfTwo(Math.ceil(t*Tu));var r=this.computeDimensions(this.capacity);this.textureWidth=r.width,this.textureHeight=r.height,this.texture&&e.deleteTexture(this.texture),this.framebuffer&&e.deleteFramebuffer(this.framebuffer),this.create()}}},{key:"bindAsRenderTarget",value:function(){var t=this.gl;t.bindFramebuffer(t.FRAMEBUFFER,this.framebuffer),t.viewport(0,0,this.textureWidth,this.textureHeight)}},{key:"bind",value:function(t){var e=this.gl;e.activeTexture(e.TEXTURE0+t),e.bindTexture(e.TEXTURE_2D,this.texture)}},{key:"getTexture",value:function(){return this.texture}},{key:"getTextureWidth",value:function(){return this.textureWidth}},{key:"getTextureHeight",value:function(){return this.textureHeight}},{key:"restore",value:function(){this.gl.getExtension("EXT_color_buffer_float"),this.create()}},{key:"kill",value:function(){var t=this.gl;this.texture&&(t.deleteTexture(this.texture),this.texture=null),this.framebuffer&&(t.deleteFramebuffer(this.framebuffer),this.framebuffer=null)}}])})(),mo=(function(n){function a(t,e){return q(this,a),ne(this,a,[t,2,e])}return ae(a,n),Y(a,[{key:"setExtremities",value:function(e,r,i){var o=e*this.TEXELS_PER_ITEM*4;this.data[o+0]=r,this.data[o+1]=i,this.markDirty(e)}},{key:"getSourceIndex",value:function(e){return this.data[e*this.TEXELS_PER_ITEM*4]}},{key:"getTargetIndex",value:function(e){return this.data[e*this.TEXELS_PER_ITEM*4+1]}},{key:"updateEdge",value:function(e,r,i,o){var s=arguments.length>4&&arguments[4]!==void 0?arguments[4]:0,l=arguments.length>5&&arguments[5]!==void 0?arguments[5]:0,u=arguments.length>6&&arguments[6]!==void 0?arguments[6]:0,d=e*this.TEXELS_PER_ITEM*4;this.data[d+2]=r,this.data[d+3]=0,this.data[d+4]=i,this.data[d+5]=o,this.data[d+6]=s,this.data[d+7]=(l&15)<<4|u&15,this.markDirty(e)}}])})(Ot);var Ah=Ce(Qe()),Rh=Ce(_n());function Su(n,a){if(n==null)return{};var t={};for(var e in n)if({}.hasOwnProperty.call(n,e)){if(a.indexOf(e)!==-1)continue;t[e]=n[e]}return t}function bo(n,a){if(n==null)return{};var t,e,r=Su(n,a);if(Object.getOwnPropertySymbols){var i=Object.getOwnPropertySymbols(n);for(e=0;e<i.length;e++)t=i[e],a.indexOf(t)===-1&&{}.propertyIsEnumerable.call(n,t)&&(r[t]=n[t])}return r}var Eu=["factor"],Au=["factor"],yo=1.5,qa={x:.5,y:.5,angle:0,ratio:1},xo=(function(n){function a(){var t;q(this,a);for(var e=arguments.length,r=new Array(e),i=0;i<e;i++)r[i]=arguments[i];return t=ne(this,a,V(r)),S(t,"minRatio",null),S(t,"maxRatio",null),S(t,"enabled",!0),S(t,"enabledZooming",!0),S(t,"enabledPanning",!0),S(t,"enabledRotation",!0),S(t,"constrainState",null),S(t,"state",O({},qa)),S(t,"previousState",O({},qa)),S(t,"nextFrame",null),S(t,"currentAnimationFrom",null),S(t,"currentAnimationTo",null),S(t,"animationCallback",null),t}return ae(a,n),Y(a,[{key:"x",get:function(){return this.state.x}},{key:"y",get:function(){return this.state.y}},{key:"angle",get:function(){return this.state.angle}},{key:"ratio",get:function(){return this.state.ratio}},{key:"getState",value:function(){return O({},this.state)}},{key:"getPreviousState",value:function(){return O({},this.previousState)}},{key:"getBoundedRatio",value:function(e){var r=e;return typeof this.minRatio=="number"&&(r=Math.max(r,this.minRatio)),typeof this.maxRatio=="number"&&(r=Math.min(r,this.maxRatio)),r}},{key:"validateState",value:function(e){var r=this.getState();return this.enabledPanning&&typeof e.x=="number"&&(r.x=e.x),this.enabledPanning&&typeof e.y=="number"&&(r.y=e.y),this.enabledZooming&&typeof e.ratio=="number"&&(r.ratio=this.getBoundedRatio(e.ratio)),this.enabledRotation&&typeof e.angle=="number"&&(r.angle=e.angle),this.constrainState?this.constrainState(r):r}},{key:"isAnimating",value:function(){return this.nextFrame!==null}},{key:"setState",value:function(e){if(!this.enabled)return this;var r=this.validateState(e);return ni(this.state,r)?this:(this.previousState=this.state,this.state=r,this.emit("updated",this.getState()),this)}},{key:"updateState",value:function(e){return this.setState(e(this.getState())),this}},{key:"animate",value:function(e,r){var i=this;return this.enabled?new Promise(function(o){return i.runAnimation(e,O(O({},ii),r),o)}):Promise.resolve()}},{key:"cancelAnimation",value:function(){return this.nextFrame!==null&&(cancelAnimationFrame(this.nextFrame),this.nextFrame=null),this.resolveAnimation(),this.emitAnimationEnd(!1),this}},{key:"zoomIn",value:function(){var e=arguments.length>0&&arguments[0]!==void 0?arguments[0]:{},r=e.factor,i=r===void 0?yo:r,o=bo(e,Eu);return this.animate({ratio:this.ratio/i},o)}},{key:"zoomOut",value:function(){var e=arguments.length>0&&arguments[0]!==void 0?arguments[0]:{},r=e.factor,i=r===void 0?yo:r,o=bo(e,Au);return this.animate({ratio:this.ratio*i},o)}},{key:"reset",value:function(e){return this.animate(qa,e)}},{key:"runAnimation",value:function(e,r,i){var o=this,s=vn(r.easing),l=Date.now(),u=this.getState(),d=this.validateState(e),c=function(){if(!o.enabled){o.cancelAnimation();return}var h=r.duration>0?(Date.now()-l)/r.duration:1;if(h>=1){o.nextFrame=null,o.setState(d),o.resolveAnimation(),o.emitAnimationEnd(!0);return}var v=s(h);o.setState({x:u.x+(d.x-u.x)*v,y:u.y+(d.y-u.y)*v,angle:u.angle+(d.angle-u.angle)*v,ratio:u.ratio+(d.ratio-u.ratio)*v}),o.nextFrame=requestAnimationFrame(c)};this.cancelAnimation(),this.currentAnimationFrom=u,this.currentAnimationTo=d,this.animationCallback=i,this.emit("animationStart",{from:u,to:d}),c()}},{key:"resolveAnimation",value:function(){var e=this.animationCallback;this.animationCallback=null,e&&e()}},{key:"emitAnimationEnd",value:function(e){var r=this.currentAnimationFrom,i=this.currentAnimationTo;!r||!i||(this.currentAnimationFrom=null,this.currentAnimationTo=null,this.emit("animationEnd",{from:r,to:i,completed:e}))}}],[{key:"from",value:function(e){var r=new a;return r.setState(e)}}])})(xn);function ve(n,a){var t=a.getBoundingClientRect();return{x:n.clientX-t.left,y:n.clientY-t.top}}function Le(n,a){var t=O(O({},ve(n,a)),{},{sigmaDefaultPrevented:!1,preventSigmaDefault:function(){t.sigmaDefaultPrevented=!0},original:n});return t}function it(n){var a="x"in n?n:O(O({},n.touches[0]||n.previousTouches[0]),{},{original:n.original,sigmaDefaultPrevented:n.sigmaDefaultPrevented,preventSigmaDefault:function(){n.sigmaDefaultPrevented=!0,a.sigmaDefaultPrevented=!0}});return a}function Ru(n,a){var t=Le(n,a);return t.delta=No(n),t}var Du=2;function Xn(n){for(var a=[],t=0,e=Math.min(n.length,Du);t<e;t++)a.push(n[t]);return a}function Ut(n,a,t){var e={touches:Xn(n.touches).map(function(r){return ve(r,t)}),previousTouches:a.map(function(r){return ve(r,t)}),sigmaDefaultPrevented:!1,preventSigmaDefault:function(){e.sigmaDefaultPrevented=!0},original:n};return e}function No(n){if(typeof n.deltaY<"u")return n.deltaY*-3/360;if(typeof n.detail<"u")return n.detail/-9;throw new Error("Captor: could not extract delta from event.")}var zo=(function(n){function a(t,e){var r;return q(this,a),r=ne(this,a),r.container=t,r.renderer=e,r}return ae(a,n),Y(a)})(xn),wu=["doubleClickTimeout","doubleClickZoomingDuration","doubleClickZoomingRatio","dragTimeout","draggedEventsTolerance","enableCameraMouseRotation","gestureTarget","inertiaDuration","inertiaRatio","zoomDuration","zoomingRatio"],Lu=wu.reduce(function(n,a){return O(O({},n),{},S({},a,En[a]))},{});function Ht(n){return n instanceof PointerEvent&&n.pointerType==="touch"}var Cu=(function(n){function a(t,e){var r;return q(this,a),r=ne(this,a,[t,e]),S(r,"enabled",!0),S(r,"draggedEvents",0),S(r,"downStartTime",null),S(r,"lastMouseX",null),S(r,"lastMouseY",null),S(r,"isMouseDown",!1),S(r,"isMoving",!1),S(r,"isPanningStage",!1),S(r,"movingTimeout",null),S(r,"startCameraState",null),S(r,"clicks",0),S(r,"doubleClickTimeout",null),S(r,"isRightMouseDown",!1),S(r,"startRotationAngle",null),S(r,"startCameraAngle",null),S(r,"currentWheelDirection",0),S(r,"lastWheelAnimationId",0),S(r,"settings",Lu),r.handleRightClick=r.handleRightClick.bind(r),r.handleDown=r.handleDown.bind(r),r.handleUp=r.handleUp.bind(r),r.handleMove=r.handleMove.bind(r),r.handleWheel=r.handleWheel.bind(r),r.handleLeave=r.handleLeave.bind(r),r.handleEnter=r.handleEnter.bind(r),t.addEventListener("contextmenu",r.handleRightClick,{capture:!1}),t.addEventListener("pointerdown",r.handleDown,{capture:!1}),t.addEventListener("wheel",r.handleWheel,{capture:!1,passive:!1}),t.addEventListener("pointerleave",r.handleLeave,{capture:!1}),t.addEventListener("pointerenter",r.handleEnter,{capture:!1}),document.addEventListener("pointermove",r.handleMove,{capture:!1}),document.addEventListener("pointerup",r.handleUp,{capture:!1}),r}return ae(a,n),Y(a,[{key:"kill",value:function(){var e=this.container;e.removeEventListener("contextmenu",this.handleRightClick),e.removeEventListener("pointerdown",this.handleDown),e.removeEventListener("wheel",this.handleWheel),e.removeEventListener("pointerleave",this.handleLeave),e.removeEventListener("pointerenter",this.handleEnter),document.removeEventListener("pointermove",this.handleMove),document.removeEventListener("pointerup",this.handleUp)}},{key:"handleClick",value:function(e){var r=this;if(this.enabled){if(this.clicks++,this.clicks===2)return this.clicks=0,typeof this.doubleClickTimeout=="number"&&(clearTimeout(this.doubleClickTimeout),this.doubleClickTimeout=null),this.handleDoubleClick(e);setTimeout(function(){r.clicks=0,r.doubleClickTimeout=null},this.settings.doubleClickTimeout),this.draggedEvents<this.settings.draggedEventsTolerance&&this.emit("click",Le(e,this.container))}}},{key:"handleRightClick",value:function(e){this.enabled&&(this.settings.enableCameraMouseRotation&&e.preventDefault(),this.emit("rightClick",Le(e,this.container)))}},{key:"handleDoubleClick",value:function(e){if(this.enabled){e.preventDefault(),e.stopPropagation();var r=Le(e,this.container);if(this.emit("doubleClick",r),!r.sigmaDefaultPrevented){var i=this.renderer.getCamera(),o=i.getBoundedRatio(i.getState().ratio/this.settings.doubleClickZoomingRatio);i.animate(this.renderer.getViewportZoomedState(ve(e,this.container),o),{easing:"quadraticInOut",duration:this.settings.doubleClickZoomingDuration})}}}},{key:"handleDown",value:function(e){if(!(!this.enabled||Ht(e))){if(e.button===0){this.startCameraState=this.renderer.getCamera().getState();var r=ve(e,this.container),i=r.x,o=r.y;this.lastMouseX=i,this.lastMouseY=o,this.draggedEvents=0,this.downStartTime=Date.now(),this.isMouseDown=!0}if(e.button===2&&this.settings.enableCameraMouseRotation){var s=ve(e,this.container),l=s.x,u=s.y,d=this.container.offsetWidth/2,c=this.container.offsetHeight/2;this.startRotationAngle=Math.atan2(u-c,l-d),this.startCameraAngle=this.renderer.getCamera().getState().angle,this.isRightMouseDown=!0}this.emit("mousedown",Le(e,this.container))}}},{key:"handleUp",value:function(e){var r=this;if(!(!this.enabled||Ht(e)||!this.isMouseDown&&!this.isRightMouseDown)){if(this.isRightMouseDown){this.isRightMouseDown=!1,this.startRotationAngle=null,this.startCameraAngle=null,this.emit("mouseup",Le(e,this.container));return}var i=this.renderer.getCamera();this.isMouseDown=!1,this.isPanningStage&&(this.isPanningStage=!1,this.renderer._setPanning(!1)),typeof this.movingTimeout=="number"&&(clearTimeout(this.movingTimeout),this.movingTimeout=null);var o=ve(e,this.container),s=o.x,l=o.y,u=i.getState(),d=i.getPreviousState();this.isMoving?i.animate({x:u.x+this.settings.inertiaRatio*(u.x-d.x),y:u.y+this.settings.inertiaRatio*(u.y-d.y)},{duration:this.settings.inertiaDuration,easing:"quadraticOut"}):(this.lastMouseX!==s||this.lastMouseY!==l)&&i.setState({x:u.x,y:u.y}),this.isMoving=!1,setTimeout(function(){var c=r.draggedEvents>0;r.draggedEvents=0;var f=r.renderer.getSetting("hideEdgesOnMove")||r.renderer.getSetting("hideLabelsOnMove");c&&f&&r.renderer.refresh()},0),this.emit("mouseup",Le(e,this.container)),(e.target===this.container||e.composedPath()[0]===this.container)&&this.handleClick(e)}}},{key:"handleMove",value:function(e){var r=this;if(!(!this.enabled||Ht(e))){var i=Le(e,this.container);if(this.emit("mousemovebody",i),(e.target===this.container||e.composedPath()[0]===this.container)&&this.emit("mousemove",i),this.isMouseDown&&this.draggedEvents++,!i.sigmaDefaultPrevented){if(this.isMouseDown){this.isMoving=!0,typeof this.movingTimeout=="number"&&clearTimeout(this.movingTimeout),this.movingTimeout=window.setTimeout(function(){r.movingTimeout=null,r.isMoving=!1},this.settings.dragTimeout);var o=this.renderer.getCamera(),s=ve(e,this.container),l=s.x,u=s.y,d=this.renderer.viewportToFramedGraph({x:this.lastMouseX,y:this.lastMouseY}),c=this.renderer.viewportToFramedGraph({x:l,y:u}),f=d.x-c.x,h=d.y-c.y,v=o.getState(),p=v.x+f,m=v.y+h;this.isPanningStage||(this.isPanningStage=!0,this.renderer._setPanning(!0)),o.setState({x:p,y:m}),this.lastMouseX=l,this.lastMouseY=u,e.preventDefault(),e.stopPropagation()}if(this.isRightMouseDown){var g=ve(e,this.container),b=g.x,y=g.y,_=this.container.offsetWidth/2,x=this.container.offsetHeight/2,T=Math.atan2(y-x,b-_),R=T-this.startRotationAngle,E=this.renderer.getCamera();E.setState({angle:this.startCameraAngle+R}),e.preventDefault(),e.stopPropagation()}}}}},{key:"handleLeave",value:function(e){Ht(e)||this.emit("mouseleave",Le(e,this.container))}},{key:"handleEnter",value:function(e){Ht(e)||this.emit("mouseenter",Le(e,this.container))}},{key:"handleWheel",value:function(e){var r=this,i=this.renderer.getCamera();if(!(!this.enabled||!i.enabledZooming)){var o=Ru(e,this.container);if(this.emit("wheel",o),!o.sigmaDefaultPrevented){var s=this.settings.gestureTarget;if(s!=="page"){if(s==="shared"&&!e.ctrlKey&&!e.metaKey){this.renderer._showGestureHint("wheel");return}var l=No(e);if(l){e.preventDefault(),e.stopPropagation();var u=i.getState().ratio,d=l>0?1/this.settings.zoomingRatio:this.settings.zoomingRatio,c=i.getBoundedRatio(u*d),f=l>0?1:-1,h=Date.now();if(u!==c&&!(this.currentWheelDirection===f&&this.lastWheelTriggerTime&&h-this.lastWheelTriggerTime<this.settings.zoomDuration/5)){var v=++this.lastWheelAnimationId;i.animate(this.renderer.getViewportZoomedState(ve(e,this.container),c),{easing:"quadraticOut",duration:this.settings.zoomDuration}).then(function(){r.lastWheelAnimationId===v&&(r.currentWheelDirection=0)}),this.currentWheelDirection=f,this.lastWheelTriggerTime=h}}}}}}},{key:"setSettings",value:function(e){this.settings=e}}])})(zo),Pu=["dragTimeout","gestureTarget","inertiaDuration","inertiaRatio","doubleClickTimeout","doubleClickZoomingRatio","doubleClickZoomingDuration","tapMoveTolerance"],Fu=Pu.reduce(function(n,a){return O(O({},n),{},S({},a,En[a]))},{}),ku=(function(n){function a(t,e){var r;return q(this,a),r=ne(this,a,[t,e]),S(r,"enabled",!0),S(r,"isMoving",!1),S(r,"hasMoved",!1),S(r,"wasMultiTouch",!1),S(r,"isPanningStage",!1),S(r,"isZoomingStage",!1),S(r,"touchMode",0),S(r,"startTouchesPositions",[]),S(r,"lastTouches",[]),S(r,"lastTap",null),S(r,"settings",Fu),r.handleStart=r.handleStart.bind(r),r.handleLeave=r.handleLeave.bind(r),r.handleMove=r.handleMove.bind(r),t.addEventListener("touchstart",r.handleStart,{capture:!1}),t.addEventListener("touchcancel",r.handleLeave,{capture:!1}),document.addEventListener("touchend",r.handleLeave,{capture:!1,passive:!1}),document.addEventListener("touchmove",r.handleMove,{capture:!1,passive:!1}),r}return ae(a,n),Y(a,[{key:"kill",value:function(){var e=this.container;e.removeEventListener("touchstart",this.handleStart),e.removeEventListener("touchcancel",this.handleLeave),document.removeEventListener("touchend",this.handleLeave),document.removeEventListener("touchmove",this.handleMove)}},{key:"getDimensions",value:function(){return{width:this.container.offsetWidth,height:this.container.offsetHeight}}},{key:"doesCapture",value:function(e){var r=this.settings.gestureTarget;return r==="graph"?!0:r==="page"?!1:e>=2}},{key:"syncStageFlags",value:function(){var e=this.touchMode===1&&this.hasMoved,r=this.touchMode===2;e!==this.isPanningStage&&(this.isPanningStage=e,this.renderer._setPanning(e)),r!==this.isZoomingStage&&(this.isZoomingStage=r,this.renderer._setZooming(r))}},{key:"handleStart",value:function(e){var r=this;if(this.enabled){var i=Xn(e.touches);if(this.touchMode=i.length,this.startCameraState=this.renderer.getCamera().getState(),this.startTouchesPositions=i.map(function(h){return ve(h,r.container)}),this.touchMode===2){var o=Z(this.startTouchesPositions,2),s=o[0],l=s.x,u=s.y,d=o[1],c=d.x,f=d.y;this.startTouchesAngle=Math.atan2(f-u,c-l),this.startTouchesDistance=Math.sqrt(Math.pow(c-l,2)+Math.pow(f-u,2))}this.syncStageFlags(),this.emit("touchdown",Ut(e,this.lastTouches,this.container)),this.lastTouches=i,this.lastTouchesPositions=this.startTouchesPositions,e.cancelable&&(this.doesCapture(e.touches.length)||this.renderer._hasNodeDrag())&&e.preventDefault()}}},{key:"handleLeave",value:function(e){if(!(!this.enabled||!this.startTouchesPositions.length)){e.cancelable&&this.doesCapture(this.touchMode)&&e.preventDefault(),this.movingTimeout&&(this.isMoving=!1,clearTimeout(this.movingTimeout));var r=!1;switch(this.touchMode){case 2:if(e.touches.length===1){this.handleStart(e),r=!0,this.wasMultiTouch=!0;break}case 1:if(this.isMoving){var i=this.renderer.getCamera(),o=i.getState(),s=i.getPreviousState();i.animate({x:o.x+this.settings.inertiaRatio*(o.x-s.x),y:o.y+this.settings.inertiaRatio*(o.y-s.y)},{duration:this.settings.inertiaDuration,easing:"quadraticOut"})}this.hasMoved=!1,this.isMoving=!1,this.touchMode=0;break}if(this.syncStageFlags(),this.emit("touchup",Ut(e,this.lastTouches,this.container)),!e.touches.length){var l=ve(this.lastTouches[0],this.container),u=this.startTouchesPositions[0],d=Math.pow(l.x-u.x,2)+Math.pow(l.y-u.y,2),c=this.wasMultiTouch;if(this.wasMultiTouch=!1,!e.touches.length&&!c&&d<Math.pow(this.settings.tapMoveTolerance,2))if(this.lastTap&&Date.now()-this.lastTap.time<this.settings.doubleClickTimeout){var f=Ut(e,this.lastTouches,this.container);if(this.emit("doubletap",f),this.lastTap=null,!f.sigmaDefaultPrevented&&this.settings.gestureTarget!=="page"){var h=this.renderer.getCamera(),v=h.getBoundedRatio(h.getState().ratio/this.settings.doubleClickZoomingRatio);h.animate(this.renderer.getViewportZoomedState(l,v),{easing:"quadraticInOut",duration:this.settings.doubleClickZoomingDuration})}}else{var p=Ut(e,this.lastTouches,this.container);this.emit("tap",p),this.lastTap={time:Date.now(),position:p.touches[0]||p.previousTouches[0]}}}this.lastTouches=Xn(e.touches),r||(this.startTouchesPositions=[])}}},{key:"handleMove",value:function(e){var r=this;if(!(!this.enabled||!this.startTouchesPositions.length)){var i=this.doesCapture(e.touches.length);i&&e.preventDefault();var o=Xn(e.touches),s=o.map(function(H){return ve(H,r.container)}),l=this.lastTouches;this.lastTouches=o,this.lastTouchesPositions=s;var u=Ut(e,l,this.container);if(this.emit("touchmove",u),!u.sigmaDefaultPrevented&&(this.hasMoved||(this.hasMoved=s.some(function(H,Q){var $=r.startTouchesPositions[Q];return $&&(H.x!==$.x||H.y!==$.y)})),!!this.hasMoved)){if(!i){this.settings.gestureTarget==="shared"&&this.renderer._showGestureHint("touch");return}this.isMoving=!0,this.syncStageFlags(),this.movingTimeout&&clearTimeout(this.movingTimeout),this.movingTimeout=window.setTimeout(function(){r.isMoving=!1},this.settings.dragTimeout);var d=this.renderer.getCamera(),c=this.startCameraState,f=this.renderer.getSetting("stagePadding");switch(this.touchMode){case 1:{var h=this.renderer.viewportToFramedGraph((this.startTouchesPositions||[])[0]),v=h.x,p=h.y,m=this.renderer.viewportToFramedGraph(s[0]),g=m.x,b=m.y;d.setState({x:c.x+v-g,y:c.y+p-b});break}case 2:{var y={x:.5,y:.5,angle:0,ratio:1},_=s[0],x=_.x,T=_.y,R=s[1],E=R.x,C=R.y,D=Math.atan2(C-T,E-x)-this.startTouchesAngle,P=Math.hypot(C-T,E-x)/this.startTouchesDistance,w=d.getBoundedRatio(c.ratio/P);y.ratio=w,y.angle=c.angle+D;var F=this.getDimensions(),A=this.renderer.viewportToFramedGraph((this.startTouchesPositions||[])[0],{cameraState:c}),L=Math.min(F.width,F.height)-2*f,I=L/F.width,k=L/F.height,N=w/L,z=x-L/2/I,G=T-L/2/k,U=rn({x:z,y:G},y.angle);z=U.x,G=U.y,y.x=A.x-z*N,y.y=A.y+G*N,d.setState(y);break}}}}}},{key:"setSettings",value:function(e){this.settings=e}}])})(zo),Iu=(function(){function n(a,t,e,r){q(this,n),S(this,"pendingNode",null),S(this,"session",null),this.graph=a,this.viewportToGraph=t,this.setNodesState=e,this.emit=r}return Y(n,[{key:"start",value:function(t,e,r,i,o){var s,l,u=this,d=r.getDraggedNodes(t),c=!1;if(this.emit("nodeDragStart",{node:t,allDraggedNodes:d,event:e,preventSigmaDefault:function(){c=!0}}),c)return!1;var f=this.graph,h=(s=r.getNodeDragPosition)!==null&&s!==void 0?s:function(_){return{x:f.getNodeAttribute(_,i),y:f.getNodeAttribute(_,o)}},v=new Map,p=M(d),m;try{for(p.s();!(m=p.n()).done;){var g=m.value;v.set(g,h(g))}}catch(_){p.e(_)}finally{p.f()}var b=r.dragPositionToAttributes,y=(l=r.setNodeDragPosition)!==null&&l!==void 0?l:b?function(_,x){return u.graph.mergeNodeAttributes(_,b(x,_))}:function(_,x){u.graph.setNodeAttribute(_,i,x.x),u.graph.setNodeAttribute(_,o,x.y)};return this.session={node:t,allNodes:d,startPosition:this.viewportToGraph(e),startNodePositions:v,setPosition:y},this.setNodesState(d,{isDragged:!0}),!0}},{key:"applyMove",value:function(t){var e=this.session,r=e.allNodes,i=e.startNodePositions,o=e.startPosition,s=e.setPosition,l=this.viewportToGraph(t),u={x:l.x-o.x,y:l.y-o.y},d=M(r),c;try{for(d.s();!(c=d.n()).done;){var f=c.value,h=i.get(f);!h||!this.graph.hasNode(f)||s(f,{x:h.x+u.x,y:h.y+u.y})}}catch(v){d.e(v)}finally{d.f()}}},{key:"end",value:function(){if(this.pendingNode=null,!this.session)return null;var t=this.session,e=t.node,r=t.allNodes;return this.setNodesState(r,{isDragged:!1}),this.session=null,{node:e,allNodes:r}}},{key:"removeNode",value:function(t){t===this.pendingNode&&(this.pendingNode=null),this.session&&(this.session.node===t?(this.setNodesState(this.session.allNodes,{isDragged:!1}),this.session=null):this.session.allNodes.includes(t)&&(this.session.allNodes=this.session.allNodes.filter(function(e){return e!==t}),this.session.startNodePositions.delete(t)))}},{key:"clear",value:function(){this.pendingNode=null,this.session=null}}])})(),Nu=(function(){function n(a,t){q(this,n),S(this,"groups",new Map),this.graph=a,this.onGroupChanged=t}return Y(n,[{key:"getGroup",value:function(t,e){var r;return(r=this.groups.get(t<e?t:e))===null||r===void 0?void 0:r.get(t<e?e:t)}},{key:"setGroup",value:function(t,e,r){var i=t<e?t:e,o=t<e?e:t,s=this.groups.get(i);r?(s||this.groups.set(i,s=new Map),s.set(o,r)):s&&(s.delete(o),s.size===0&&this.groups.delete(i))}},{key:"sortGroup",value:function(t,e){var r=this;t.sort(function(i,o){var s=r.graph.source(i)===e||!r.graph.isDirected(i)?0:1,l=r.graph.source(o)===e||!r.graph.isDirected(o)?0:1;return s-l})}},{key:"register",value:function(t,e,r){var i,o=(i=this.getGroup(e,r))!==null&&i!==void 0?i:this.graph.edges(e,r).filter(function(s){return s!==t});o.includes(t)||o.push(t),!(o.length<2)&&(this.sortGroup(o,e<r?e:r),this.setGroup(e,r,o),this.onGroupChanged(o,o.length))}},{key:"unregister",value:function(t,e,r){var i=this.getGroup(e,r);if(i){var o=i.indexOf(t);o!==-1&&(i.splice(o,1),i.length<2&&this.setGroup(e,r,null),i.length>0&&this.onGroupChanged(i,i.length))}}},{key:"getSiblings",value:function(t,e,r){var i;return((i=this.getGroup(e,r))!==null&&i!==void 0?i:[]).filter(function(o){return o!==t})}},{key:"rebuild",value:function(t,e){this.groups.clear();for(var r=t.slice().sort(),i=new Set,o=1,s=r.length;o<s;o++)r[o]===r[o-1]&&i.add(r[o]);if(i.size!==0){for(var l=new Map,u=0,d=t.length;u<d;u++){var c=t[u];if(i.has(c)){var f=l.get(c);f||l.set(c,f=[]),f.push(e(u))}}var h=M(l.values()),v;try{for(h.s();!(v=h.n()).done;){var p=v.value,m=this.graph.source(p[0]),g=this.graph.target(p[0]);this.sortGroup(p,m<g?m:g),this.setGroup(m,g,p),this.onGroupChanged(p,p.length)}}catch(b){h.e(b)}finally{h.f()}}}},{key:"clear",value:function(){this.groups.clear()}}])})();function _o(n,a){var t;if(n===!1||n==="extend"||n==="separate")return n;var e=n[a];return e!==void 0?e:(t=n.default)!==null&&t!==void 0?t:!1}function To(n){return n===!1?!1:n==="extend"||n==="separate"?!0:Object.values(n).some(function(a){return a==="extend"||a==="separate"})}function So(n){return n==="separate"?!0:n===!1||n==="extend"?!1:n.default==="separate"?!0:Object.values(n).includes("separate")}var ue={node:{parent:null,eventSuffix:"Node",payloadKey:"node",isEnabled:function(){return!0},writesPickingThisFrame:function(){return!0},setHover:function(a,t,e){return a.setNodeState(t,{isHovered:e})},getCursor:function(a,t){var e;return(e=a.nodeDataCache[t])===null||e===void 0?void 0:e.cursor},isHitValid:function(a,t){var e;return((e=a.nodeDataCache[t])===null||e===void 0?void 0:e.visibility)!=="hidden"}},edge:{parent:null,eventSuffix:"Edge",payloadKey:"edge",isEnabled:function(a){return!!a.settings.enableEdgeEvents},writesPickingThisFrame:function(a){return!!a.settings.enableEdgeEvents},setHover:function(a,t,e){return a.setEdgeState(t,{isHovered:e})},getCursor:function(a,t){var e,r,i;return(e=a.edgeData[(r=(i=a.edgeDataTexture)===null||i===void 0?void 0:i.getIndex(t))!==null&&r!==void 0?r:-1])===null||e===void 0?void 0:e.cursor}},nodeLabel:{parent:"node",eventSuffix:"NodeLabel",payloadKey:"node",isEnabled:function(a){return So(a.settings.nodeLabelEvents)},writesPickingThisFrame:function(a){return To(a.settings.nodeLabelEvents)},setHover:function(a,t,e){return a.setNodeState(t,{isLabelHovered:e})},getCursor:function(a,t){var e;return(e=a.nodeDataCache[t])===null||e===void 0?void 0:e.labelCursor},resolveForVerb:function(a,t,e){var r=_o(e.settings.nodeLabelEvents,t);return r===!1?null:r==="extend"?{kind:"node",key:a.key}:a}},edgeLabel:{parent:"edge",eventSuffix:"EdgeLabel",payloadKey:"edge",isEnabled:function(a){return So(a.settings.edgeLabelEvents)},writesPickingThisFrame:function(a){return To(a.settings.edgeLabelEvents)},setHover:function(a,t,e){return a.setEdgeState(t,{isLabelHovered:e})},getCursor:function(a,t){var e,r,i;return(e=a.edgeData[(r=(i=a.edgeDataTexture)===null||i===void 0?void 0:i.getIndex(t))!==null&&r!==void 0?r:-1])===null||e===void 0?void 0:e.labelCursor},resolveForVerb:function(a,t,e){var r=_o(e.settings.edgeLabelEvents,t);return r===!1?null:r==="extend"?{kind:"edge",key:a.key}:a}}},st=["node","edge","nodeLabel","edgeLabel"];function zu(n){return{offsets:{node:1,edge:1,nodeLabel:1,edgeLabel:1},keys:{node:[],edge:[],nodeLabel:[],edgeLabel:[]},indexOf:n}}function Xe(n,a,t){var e,r=n.keys[a];if(r.length===0)return 0;var i=n.indexOf[(e=ue[a].parent)!==null&&e!==void 0?e:a](t);return i>=0&&r[i]===t?n.offsets[a]+i:0}function Eo(n,a){var t=M(st),e;try{for(t.s();!(e=t.n()).done;){var r=e.value,i=a-n.offsets[r],o=n.keys[r];if(!(i<0||i>=o.length)){var s=o[i];return s===void 0?null:{kind:r,key:s}}}}catch(l){t.e(l)}finally{t.f()}return null}function Vn(n,a){var t=M(st),e;try{for(t.s();!(e=t.n()).done;){var r=e.value;(r===a||ue[r].parent===a)&&(n.keys[r]=[])}}catch(u){t.e(u)}finally{t.f()}var i=1,o=M(st),s;try{for(o.s();!(s=o.n()).done;){var l=s.value;if(l===a)break;i+=n.keys[l].length}}catch(u){o.e(u)}finally{o.f()}n.offsets[a]=i}function Ao(n,a,t){var e=n.keys[a];return e.push(t),n.offsets[a]+e.length-1}function Ro(n,a,t){var e=n.indexOf[a](t),r=n.keys[a];e>=0&&r[e]===t&&(r[e]=void 0)}function Gu(n,a){var t=1,e=M(st),r;try{for(e.s();!(r=e.n()).done;){var i=r.value;ue[i].parent===null&&(t=Math.max(t,n.offsets[i]+n.keys[i].length))}}catch(d){e.e(d)}finally{e.f()}var o=M(st),s;try{for(o.s();!(s=o.n()).done;){var l=s.value,u=ue[l];u.parent!==null&&(n.offsets[l]=t,n.keys[l]=u.isEnabled(a)?n.keys[u.parent]:[],t+=n.keys[l].length)}}catch(d){o.e(d)}finally{o.f()}}function Mu(n){return{offsets:O({},n.offsets),keys:O({},n.keys)}}function Ou(n,a){var t=M(st),e;try{for(t.s();!(e=t.n()).done;){var r=e.value,i=n.keys[r],o=a.keys[r];if(i.length!==o.length)return!1;if(i.length!==0){if(n.offsets[r]!==a.offsets[r])return!1;if(i!==o){for(var s=0,l=i.length;s<l;s++)if(i[s]!==o[s])return!1}}}}catch(u){t.e(u)}finally{t.f()}return!0}function Do(n,a,t){ue[a.kind].setHover(n,a.key,t)}function Bu(n,a){return ue[a.kind].getCursor(n,a.key)}function $t(n,a){return"".concat(a).concat(ue[n].eventSuffix)}function Vt(n,a){return O(O({},a),{},S({},ue[n.kind].payloadKey,n.key))}function Wu(n,a,t){var e=ue[a.kind].resolveForVerb;return e?e(a,t,n):a}function Uu(n,a){var t=ue[a.kind].isHitValid;return t?t(n,a.key):!0}function Ya(n){return st.filter(function(a){return a===n||ue[a].parent===n})}function Go(n,a,t){return a&&(a=Wu(n,a,t)),a&&!Uu(n,a)&&(a=null),a}function Ka(n,a,t){var e=t==="wheel"?n.stateManager.hovered:n.getHitAtPosition(a);return Go(n,e,t)}function Hu(n,a){return!n||!a?n===a:n.kind===a.kind&&n.key===a.key}function Mo(n,a,t){var e={event:t,preventSigmaDefault:function(){return t.preventSigmaDefault()}},r=n.dragManager.session,i=r?{kind:"node",key:r.node}:Go(n,a,"enter"),o=n.stateManager,s=o.hovered;Hu(s,i)||(s&&(Do(n,s,!1),n.emit($t(s.kind,"leave"),Vt(s,e))),o.setHovered(i),i&&(Do(n,i,!0),n.emit($t(i.kind,"enter"),Vt(i,e))),n.updateContainerCursor())}function $u(n,a,t,e){e.handleResize=function(){return n.scheduleRender()},window.addEventListener("resize",e.handleResize),e.handleMove=function(i){n.hoverResolver.pointerMoved(it(i))},e.handleMoveBody=function(i){var o=it(i),s=n.dragManager;if(s.pendingNode&&!s.session){var l=n.nodeStyleAnalysis,u=l.xAttribute,d=l.yAttribute,c=n.settings;s.start(s.pendingNode,o,c,u||"x",d||"y"),s.pendingNode=null}s.session&&(s.applyMove(o),n.emit("nodeDrag",{node:s.session.node,allDraggedNodes:s.session.allNodes,event:o}),o.preventSigmaDefault()),n.emit("moveBody",{event:o,preventSigmaDefault:function(){return o.preventSigmaDefault()}})},e.handleLeave=function(i){var o=it(i),s={event:o,preventSigmaDefault:function(){return o.preventSigmaDefault()}};n.hoverResolver.pointerLeft(),Mo(n,null,o),n.emit("leaveStage",s)},e.handleEnter=function(i){var o=it(i);n.emit("enterStage",{event:o,preventSigmaDefault:function(){return o.preventSigmaDefault()}})};var r=function(o){return function(s){var l=it(s),u={event:l,preventSigmaDefault:function(){return l.preventSigmaDefault()}},d=Ka(n,l,o);if(d){n.emit($t(d.kind,o),Vt(d,u));return}n.emit("".concat(o,"Stage"),u)}};e.handleClick=r("click"),e.handleRightClick=r("rightClick"),e.handleDoubleClick=r("doubleClick"),e.handleWheel=r("wheel"),e.handleDown=function(i){var o=it(i),s={event:o,preventSigmaDefault:function(){return o.preventSigmaDefault()}},l=Ka(n,o,"down");if(l){l.kind==="node"&&n.settings.enableNodeDrag&&(n.dragManager.pendingNode=l.key),n.emit($t(l.kind,"down"),Vt(l,s));return}n.emit("downStage",s)},e.handleUp=function(i){var o=it(i),s={event:o,preventSigmaDefault:function(){return o.preventSigmaDefault()}},l=n.dragManager.end();l&&n.emit("nodeDragEnd",O({node:l.node,allDraggedNodes:l.allNodes},s));var u=Ka(n,o,"up");if(u){n.emit($t(u.kind,"up"),Vt(u,s));return}n.emit("upStage",s)},a.on("mousemove",e.handleMove),a.on("mousemovebody",e.handleMoveBody),a.on("click",e.handleClick),a.on("rightClick",e.handleRightClick),a.on("doubleClick",e.handleDoubleClick),a.on("wheel",e.handleWheel),a.on("mousedown",e.handleDown),a.on("mouseup",e.handleUp),a.on("mouseleave",e.handleLeave),a.on("mouseenter",e.handleEnter),t.on("touchdown",e.handleDown),t.on("touchdown",e.handleMove),t.on("touchup",e.handleUp),t.on("touchmove",e.handleMove),t.on("tap",e.handleClick),t.on("doubletap",e.handleDoubleClick),t.on("touchmove",e.handleMoveBody)}function Vu(n,a){var t=n.graph,e=new Set(["x","y","zIndex","type"]);a.eachNodeAttributesUpdatedGraphUpdate=function(r){var i,o=(i=r.hints)===null||i===void 0?void 0:i.attributes;if(!(o&&n.moveNodes(t.nodes(),o))){var s=!o||o.some(function(l){return e.has(l)});n.refresh({partialGraph:{nodes:t.nodes()},skipIndexation:!s,schedule:!0})}},a.eachEdgeAttributesUpdatedGraphUpdate=function(r){var i,o=(i=r.hints)===null||i===void 0?void 0:i.attributes,s=o&&["zIndex","type"].some(function(l){return o?.includes(l)});n.refresh({partialGraph:{edges:t.edges()},skipIndexation:!s,schedule:!0})},a.addNodeGraphUpdate=function(r){n.refresh({partialGraph:{nodes:[r.key]},skipIndexation:!1,schedule:!0})},a.updateNodeGraphUpdate=function(r){n.refresh({partialGraph:{nodes:[r.key]},skipIndexation:!1,schedule:!0})},a.dropNodeGraphUpdate=function(r){n.removeNode(r.key),n.scheduleProcess()},a.addEdgeGraphUpdate=function(r){var i=r.key;n.markNodesDirty([r.source,r.target]),n.edgeGroups.register(i,r.source,r.target);var o=n.edgeGroups.getSiblings(i,r.source,r.target);n.refresh({partialGraph:{edges:[i].concat(V(o))},schedule:!0})},a.updateEdgeGraphUpdate=function(r){n.refresh({partialGraph:{edges:[r.key]},skipIndexation:!1,schedule:!0})},a.dropEdgeGraphUpdate=function(r){var i=r.key;n.markNodesDirty([r.source,r.target]);var o=n.edgeGroups.getSiblings(i,r.source,r.target);n.edgeGroups.unregister(i,r.source,r.target),n.removeEdge(i);var s=M(o),l;try{for(s.s();!(l=s.n()).done;){var u=l.value;n.addEdge(u)}}catch(d){s.e(d)}finally{s.f()}n.scheduleProcess()},a.clearEdgesGraphUpdate=function(){n.clearEdgeState(),n.clearEdgeIndices(),n.refresh({schedule:!0})},a.clearGraphUpdate=function(){n.clearEdgeState(),n.clearNodeState(),n.clearEdgeIndices(),n.clearNodeIndices(),n.refresh({schedule:!0})},t.on("nodeAdded",a.addNodeGraphUpdate),t.on("nodeDropped",a.dropNodeGraphUpdate),t.on("nodeAttributesUpdated",a.updateNodeGraphUpdate),t.on("eachNodeAttributesUpdated",a.eachNodeAttributesUpdatedGraphUpdate),t.on("edgeAdded",a.addEdgeGraphUpdate),t.on("edgeDropped",a.dropEdgeGraphUpdate),t.on("edgeAttributesUpdated",a.updateEdgeGraphUpdate),t.on("eachEdgeAttributesUpdated",a.eachEdgeAttributesUpdatedGraphUpdate),t.on("edgesCleared",a.clearEdgesGraphUpdate),t.on("cleared",a.clearGraphUpdate)}function ju(n,a){n.removeListener("nodeAdded",a.addNodeGraphUpdate),n.removeListener("nodeDropped",a.dropNodeGraphUpdate),n.removeListener("nodeAttributesUpdated",a.updateNodeGraphUpdate),n.removeListener("eachNodeAttributesUpdated",a.eachNodeAttributesUpdatedGraphUpdate),n.removeListener("edgeAdded",a.addEdgeGraphUpdate),n.removeListener("edgeDropped",a.dropEdgeGraphUpdate),n.removeListener("edgeAttributesUpdated",a.updateEdgeGraphUpdate),n.removeListener("eachEdgeAttributesUpdated",a.eachEdgeAttributesUpdatedGraphUpdate),n.removeListener("edgesCleared",a.clearEdgesGraphUpdate),n.removeListener("cleared",a.clearGraphUpdate)}var Xu={x:.5,y:.5,angle:0,ratio:1},qu=8,Yu=.001;function Ku(n){var a=n.coords,t=n.nodeData,e=n.dimensions,r=n.stagePadding,i=n.zoomToSizeRatioFunction,o=n.itemSizesReference,s=n.minNodeSize,l=n.fitLabels,u=n.nodeLabelBox,d=Object.keys(a);if(!d.length)return n.extent;for(var c=i(1)||1,f=o==="positions",h=e.width,v=e.height,p=n.extent,m=0;m<qu;m++){for(var g=Sn(p),b={width:p.x[1]-p.x[0]||1,height:p.y[1]-p.y[0]||1},y=Fe(Xu,e,b,r),_=wo(y,g({x:0,y:0}),h,v),x=wo(y,g({x:1,y:0}),h,v),T=Math.hypot(x.x-_.x,x.y-_.y)||1,R=1/0,E=-1/0,C=1/0,D=-1/0,P=0,w=d.length;P<w;P++){var F=d[P],A=t[F],L=Math.max(A.size/c*(f?T:1),s),I=-L,k=L,N=-L,z=L;if(l){var G=u(A,L);G&&(G.minX<I&&(I=G.minX),G.maxX>k&&(k=G.maxX),G.minY<N&&(N=G.minY),G.maxY>z&&(z=G.maxY))}var U=a[F],H=U.x,Q=U.y;R=Math.min(R,H+I/T),E=Math.max(E,H+k/T),C=Math.min(C,Q-z/T),D=Math.max(D,Q-N/T)}var $={x:[R,E],y:[C,D]},X=Math.max($.x[1]-$.x[0],$.y[1]-$.y[0])||1,se=Math.max(Math.abs($.x[0]-p.x[0]),Math.abs($.x[1]-p.x[1]),Math.abs($.y[0]-p.y[0]),Math.abs($.y[1]-p.y[1]));if(p=$,se/X<Yu)break}return p}function wo(n,a,t,e){var r=Ye(n,a);return{x:(1+r.x)*t/2,y:(1-r.y)*e/2}}var Zu=typeof navigator<"u"&&/Mac|iP(hone|ad|od)/.test(navigator.platform),Qu=1500,Ju=`.sigma-gesture-hint {
  position: absolute;
  inset: 0;
  display: flex;
  align-items: center;
  justify-content: center;
  text-align: center;
  padding: 1em;
  background: #00000066;
  color: #ffffff;
  font-size: 1em;
  pointer-events: none;
  transition: opacity 0.1s;
}`;function Lo(n){var a,t,e=ft("style");e.textContent=n,document.head.appendChild(e);var r=((a=(t=e.sheet)===null||t===void 0?void 0:t.cssRules.length)!==null&&a!==void 0?a:0)>0;return e.remove(),r}var ot=null;function ed(){return ot===null&&(ot=Ju,Lo("@scope {}")&&(ot=`@scope {
`.concat(ot,`
}`)),Lo("@layer sigma-gesture-hint {}")&&(ot=`@layer sigma-gesture-hint {
`.concat(ot,`
}`))),ot}var td=(function(){function n(a){q(this,n),S(this,"hideTimeout",null),this.styleElement=ft("style"),this.styleElement.textContent=ed(),a.appendChild(this.styleElement),this.element=ft("div",{opacity:"0"},{class:"sigma-gesture-hint"}),a.appendChild(this.element)}return Y(n,[{key:"show",value:function(t,e){var r=this,i=t==="touch"?e.sharedGestureTouchMessage:Zu?e.sharedGestureAppleWheelMessage:e.sharedGestureWheelMessage;i&&(this.element.textContent=i,this.element.style.opacity="1",typeof this.hideTimeout=="number"&&clearTimeout(this.hideTimeout),this.hideTimeout=window.setTimeout(function(){r.hideTimeout=null,r.element.style.opacity="0"},Qu))}},{key:"kill",value:function(){typeof this.hideTimeout=="number"&&clearTimeout(this.hideTimeout),this.styleElement.remove(),this.element.remove()}}])})(),nd=(function(){function n(a){q(this,n),S(this,"readBuffer",null),S(this,"fence",null),S(this,"result",new Uint8Array(4)),S(this,"generation",0),S(this,"readGeneration",0),S(this,"lastEvent",null),S(this,"active",!1),S(this,"dirty",!1),S(this,"rafId",null),S(this,"killed",!1),this.options=a}return Y(n,[{key:"pointerMoved",value:function(t){this.lastEvent=t,this.active=!0,!this.options.isRenderPending()&&this.request()}},{key:"pointerLeft",value:function(){this.active=!1,this.dirty=!1}},{key:"frameRendered",value:function(){this.request()}},{key:"invalidate",value:function(){this.generation++}},{key:"request",value:function(){if(!(this.killed||!this.active||!this.lastEvent)){if(this.fence){this.dirty=!0;return}this.startRead()}}},{key:"startRead",value:function(){var t=this.options,e=t.gl,r=t.getFrameBuffer,i=t.getPixelRatio,o=t.getDownSizingRatio;this.readGeneration=this.generation;var s=this.lastEvent,l=on(e,s.x,s.y,i(),o()),u=Z(l,2),d=u[0],c=u[1];this.readBuffer||(this.readBuffer=e.createBuffer()),e.bindFramebuffer(e.FRAMEBUFFER,r()),e.bindBuffer(e.PIXEL_PACK_BUFFER,this.readBuffer),e.bufferData(e.PIXEL_PACK_BUFFER,4,e.STREAM_READ),e.readPixels(d,c,1,1,e.RGBA,e.UNSIGNED_BYTE,0),e.bindBuffer(e.PIXEL_PACK_BUFFER,null),e.bindFramebuffer(e.FRAMEBUFFER,null),this.fence=e.fenceSync(e.SYNC_GPU_COMMANDS_COMPLETE,0),e.flush(),this.schedulePoll(s)}},{key:"schedulePoll",value:function(t){var e=this;this.rafId=requestAnimationFrame(function(){e.rafId=null,e.poll(t)})}},{key:"poll",value:function(t){var e=this.options,r=e.gl,i=e.onIndex;if(!(this.killed||!this.fence)){var o=r.clientWaitSync(this.fence,0,0);if(o===r.TIMEOUT_EXPIRED){this.schedulePoll(t);return}if(r.deleteSync(this.fence),this.fence=null,o!==r.WAIT_FAILED&&this.readGeneration===this.generation){r.bindBuffer(r.PIXEL_PACK_BUFFER,this.readBuffer),r.getBufferSubData(r.PIXEL_PACK_BUFFER,0,this.result),r.bindBuffer(r.PIXEL_PACK_BUFFER,null);var s=Z(this.result,4),l=s[0],u=s[1],d=s[2],c=s[3];this.active&&i(sn(l,u,d,c),t)}this.dirty&&(this.dirty=!1,this.active&&this.lastEvent&&!this.options.isRenderPending()&&this.startRead())}}},{key:"reset",value:function(){this.rafId!==null&&cancelAnimationFrame(this.rafId),this.rafId=null,this.fence=null,this.readBuffer=null,this.dirty=!1}},{key:"kill",value:function(){this.killed=!0,this.rafId!==null&&cancelAnimationFrame(this.rafId),this.rafId=null;var t=this.options.gl;this.fence&&t.deleteSync(this.fence),this.fence=null,this.readBuffer&&t.deleteBuffer(this.readBuffer),this.readBuffer=null}}])})(),Co=(function(){function n(a,t){q(this,n),this.key=a,this.size=t}return Y(n,null,[{key:"compare",value:function(t,e){return t.size>e.size?-1:t.size<e.size||t.key>e.key?1:-1}}])})(),jn=(function(){function n(){q(this,n),S(this,"width",0),S(this,"height",0),S(this,"cellSize",0),S(this,"columns",0),S(this,"rows",0),S(this,"cells",{})}return Y(n,[{key:"resizeAndClear",value:function(t,e){this.width=t.width,this.height=t.height,this.cellSize=e,this.columns=Math.ceil(t.width/e),this.rows=Math.ceil(t.height/e),this.cells={}}},{key:"getIndex",value:function(t){var e=Math.floor(t.x/this.cellSize),r=Math.floor(t.y/this.cellSize);return r*this.columns+e}},{key:"add",value:function(t,e,r){var i=new Co(t,e),o=this.getIndex(r),s=this.cells[o];s||(s=[],this.cells[o]=s),s.push(i)}},{key:"organize",value:function(){for(var t in this.cells){var e=this.cells[t];e.sort(Co.compare)}}},{key:"getLabelsToDisplay",value:function(t,e,r){var i=this.cellSize*this.cellSize,o=i/t/t,s=o*e/i,l=Math.ceil(s),u=[];if(r)for(var d=Math.max(0,Math.floor(r.x1/this.cellSize)),c=Math.min(this.columns-1,Math.floor(r.x2/this.cellSize)),f=Math.max(0,Math.floor(r.y1/this.cellSize)),h=Math.min(this.rows-1,Math.floor(r.y2/this.cellSize)),v=f;v<=h;v++)for(var p=d;p<=c;p++){var m=v*this.columns+p,g=this.cells[m];if(g)for(var b=0;b<Math.min(l,g.length);b++)u.push(g[b].key)}else for(var y in this.cells)for(var _=this.cells[y],x=0;x<Math.min(l,_.length);x++)u.push(_[x].key);return u}}])})();function ad(n){var a=n.graph,t=n.hoveredNode,e=n.highlightedNodes,r=n.displayedNodeLabels,i=new Set,o=new Set(e);t&&o.add(t);var s=M(o),l;try{for(s.s();!(l=s.n()).done;){var u=l.value;a.hasNode(u)&&a.forEachEdge(u,function(h){i.add(h)})}}catch(h){s.e(h)}finally{s.f()}var d=M(r),c;try{var f=function(){var v=c.value;if(o.has(v))return 1;a.forEachEdge(v,function(p,m,g,b){var y=g===v?b:g;r.has(y)&&i.add(p)})};for(d.s();!(c=d.n()).done;)f()}catch(h){d.e(h)}finally{d.f()}return Array.from(i)}var _t=150,Tt=50,rd={both:0,node:1,label:2},id={over:0,above:1,below:2,auto:3},od=3,sd=(function(){function n(a){q(this,n),S(this,"labelGrid",new jn),S(this,"edgeAnchorGrid",new jn),S(this,"displayedNodeLabels",new Set),S(this,"displayedEdgeLabels",new Set),S(this,"edgeLabelCandidates",[]),S(this,"renderedNodeLabels",new Set),S(this,"labelSizeCache",new Map),S(this,"framePassPoints",new Float32Array(0)),S(this,"labelsDirty",!0),S(this,"nodeLabelsBufferDepth",null),S(this,"edgeLabelsBufferDepth",null),this.internals=a}return Y(n,[{key:"resetFrame",value:function(){this.displayedNodeLabels=new Set,this.renderedNodeLabels=new Set,this.labelSizeCache.clear()}},{key:"clearEdgeLabels",value:function(){this.displayedEdgeLabels=new Set}},{key:"resetLabelGrid",value:function(){this.labelGrid=new jn,this.edgeAnchorGrid=new jn}},{key:"processWebGLLabels",value:function(t){for(var e,r=this.internals,i=r.labelProgram,o=r.primitives,s=r.nodeDataCache,l=(o==null||(e=o.nodes)===null||e===void 0||(e=e.label)===null||e===void 0||(e=e.font)===null||e===void 0?void 0:e.family)||"sans-serif",u=new Map,d=0,c=t.length;d<c;d++){var f=t[d],h=s[f];if(!(h.visibility==="hidden"||!h.label)){var v=h.labelFont||l,p=u.get(v);p?p.push(h.label):u.set(v,[h.label])}}var m=M(u),g;try{for(m.s();!(g=m.n()).done;){var b=Z(g.value,2),y=b[0],_=b[1],x=Rn(y),T=x.family,R=x.weight,E=x.style,C=i.registerFont(T,R,E);i.ensureGlyphsReady(_,C)}}catch(D){m.e(D)}finally{m.f()}}},{key:"measureNodeLabel",value:function(t){var e,r;if(!t.label)return{width:0,height:0,textHeight:0};var i=this.internals,o=i.labelProgram,s=i.primitives,l=(e=t.labelSize)!==null&&e!==void 0?e:14,u=t.labelFont||(s==null||(r=s.nodes)===null||r===void 0||(r=r.label)===null||r===void 0||(r=r.font)===null||r===void 0?void 0:r.family)||"sans-serif",d="".concat(t.label,"|").concat(l,"|").concat(u);if(this.labelSizeCache.has(d))return this.labelSizeCache.get(d);var c=Rn(u),f=c.family,h=c.weight,v=c.style,p=o.registerFont(f,h,v),m=o.measureLabel(t.label,l,p);return this.labelSizeCache.set(d,m),m}},{key:"nodeLabelBox",value:function(t,e){var r,i,o,s,l;if(t.visibility==="hidden"||t.labelVisibility==="hidden")return null;var u=this.measureNodeLabel(t),d=u.width,c=u.height,f=u.textHeight;if(!d)return null;var h=(r=(i=this.internals.primitives)===null||i===void 0||(i=i.nodes)===null||i===void 0||(i=i.label)===null||i===void 0?void 0:i.margin)!==null&&r!==void 0?r:at,v=e+h,p=t.labelBackgroundColor?(o=t.labelBackgroundPadding)!==null&&o!==void 0?o:Mn:0,m=d/2,g=c/2,b=m+p,y=g+p,_=f/2,x=0,T=0;switch((s=t.labelPosition)!==null&&s!==void 0?s:"right"){case"left":x=-(v+m);break;case"above":T=-(v+_);break;case"below":T=v+_;break;case"over":break;default:x=v+m}var R=(l=t.labelAngle)!==null&&l!==void 0?l:0,E=rn({x,y:T},R),C=E.x,D=E.y,P=Math.abs(Math.cos(R)),w=Math.abs(Math.sin(R)),F=P*b+w*y,A=w*b+P*y;return{minX:C-F,maxX:C+F,minY:D-A,maxY:D+A}}},{key:"computeDisplayedNodeLabels",value:function(){var t=this.internals.getCameraState(),e=this.internals.getDimensions(),r=e.width,i=e.height,o=this.internals.viewportToFramedGraph({x:-_t,y:-Tt}),s=this.internals.viewportToFramedGraph({x:r+_t,y:-Tt}),l=this.internals.viewportToFramedGraph({x:-_t,y:i+Tt}),u=this.internals.viewportToFramedGraph({x:r+_t,y:i+Tt}),d=Math.min(o.x,s.x,l.x,u.x),c=Math.max(o.x,s.x,l.x,u.x),f=Math.min(o.y,s.y,l.y,u.y),h=Math.max(o.y,s.y,l.y,u.y),v=Fe({x:.5,y:.5,ratio:1,angle:0},{width:r,height:i},this.internals.getGraphDimensions(),this.internals.getStagePadding()),p=function(z){var G=Ye(v,z);return{x:(1+G.x)*r/2,y:(1-G.y)*i/2}},m=p({x:d,y:f}),g=p({x:c,y:f}),b=p({x:d,y:h}),y=p({x:c,y:h}),_={x1:Math.min(m.x,g.x,b.x,y.x),y1:Math.min(m.y,g.y,b.y,y.y),x2:Math.max(m.x,g.x,b.x,y.x),y2:Math.max(m.y,g.y,b.y,y.y)},x=this.internals,T=x.settings,R=x.nodeDataCache,E=x.nodesWithForcedLabels,C=this.labelGrid.getLabelsToDisplay(t.ratio,T.labelDensity,_);Sa(C,E);for(var D=0,P=C.length;D<P;D++){var w=C[D],F=R[w];if(!this.displayedNodeLabels.has(w)&&!(F.visibility==="hidden"||F.labelVisibility==="hidden")&&F.label&&!(F.x<d||F.x>c||F.y<f||F.y>h)){var A=this.internals.framedGraphToViewport(F),L=A.x,I=A.y,k=Math.max(this.internals.scaleSize(F.size),T.minNodeSize);!We(F)&&k<T.labelRenderedSizeThreshold||L<-_t-k||L>r+_t+k||I<-Tt-k||I>i+Tt+k||this.displayedNodeLabels.add(w)}}}},{key:"buildFramePassPoints",value:function(){var t=this.internals,e=t.nodeDataCache,r=t.nodeDataTexture;if(!r)return{data:this.framePassPoints,count:0};var i=this.displayedNodeLabels.size*3;this.framePassPoints.length<i&&(this.framePassPoints=new Float32Array(i));var o=this.framePassPoints,s=0,l=M(this.displayedNodeLabels),u;try{for(l.s();!(u=l.n()).done;){var d,c,f=u.value,h=e[f];if(h){var v=r.getIndex(f);v<0||(o[s*3]=v,o[s*3+1]=(d=nt[h.labelPosition||Re.labelPosition])!==null&&d!==void 0?d:0,o[s*3+2]=(c=h.labelAngle)!==null&&c!==void 0?c:0,s++)}}}catch(p){l.e(p)}finally{l.f()}return{data:o,count:s}}},{key:"renderWebGLLabels",value:function(t,e){var r=this.internals,i=r.nodeDataCache,o=r.labelProgram,s=r.primitives,l=r.nodeDataTexture,u=[],d=M(this.displayedNodeLabels),c;try{for(d.s();!(c=d.n()).done;){var f=c.value;if(!this.renderedNodeLabels.has(f)){var h=i[f];e&&h.labelDepth!==e||(this.renderedNodeLabels.add(f),u.push(f))}}}catch(re){d.e(re)}finally{d.f()}if(u.length!==0){if(this.labelsDirty||this.nodeLabelsBufferDepth!==e){var v,p,m;this.nodeLabelsBufferDepth=e;for(var g=0,b=0,y=u.length;b<y;b++){var _=i[u[b]];g+=_.label.length}o.reallocate(g);for(var x=14,T=(v=s==null||(p=s.nodes)===null||p===void 0||(p=p.label)===null||p===void 0?void 0:p.margin)!==null&&v!==void 0?v:at,R=Re.labelPosition,E=(s==null||(m=s.nodes)===null||m===void 0||(m=m.label)===null||m===void 0||(m=m.font)===null||m===void 0?void 0:m.family)||"sans-serif",C=new Map,D=0,P=0,w=u.length;P<w;P++){var F,A,L,I,k=u[P],N=i[k],z=N.labelFont||E,G=C.get(z);if(G===void 0){var U=Rn(z),H=U.family,Q=U.weight,$=U.style;G=o.registerFont(H,Q,$),C.set(z,G)}var X={text:N.label,x:N.x,y:N.y,size:(F=N.labelSize)!==null&&F!==void 0?F:x,color:N.labelColor,nodeSize:N.size,margin:T,position:(A=N.labelPosition)!==null&&A!==void 0?A:R,hidden:!1,forceLabel:We(N),type:"default",zIndex:(L=N.zIndex)!==null&&L!==void 0?L:0,parentType:"node",parentKey:k,fontKey:G,labelAngle:(I=N.labelAngle)!==null&&I!==void 0?I:0,nodeIndex:l.getIndex(k)},se=o.processLabel(k,D,X);D+=se}o.invalidateBuffers()}o.render(t)}}},{key:"renderBackdrops",value:function(t,e){var r=this.internals,i=r.backdropProgram,o=r.nodeDataCache,s=r.nodesWithBackdrop,l=r.attachmentManager,u=r.pixelRatio,d=r.nodeDataTexture,c=[],f=M(s),h;try{for(f.s();!(h=f.n()).done;){var v,p=h.value,m=o[p];if(!(!m||m.visibility==="hidden")&&!(e&&m.depth!==e)){var g=(v=d?.getIndex(p))!==null&&v!==void 0?v:-1;g<0||c.push({key:p,nodeIndex:g})}}}catch(qe){f.e(qe)}finally{f.f()}if(c.length!==0){i.reallocate(c.length);for(var b=0;b<c.length;b++){var y,_,x,T,R,E,C,D,P=c[b],w=P.key,F=P.nodeIndex,A=o[w],L=this.displayedNodeLabels.has(w),I=L?this.measureNodeLabel(A):{width:0,height:0,textHeight:0},k=I.textHeight,N=I.width,z=I.height,G=0,U=0;if(L&&A.labelAttachment&&l){var H=l.getEntry(w,A.labelAttachment);if(H){var Q=A.labelAttachmentPlacement||"below";if(Q==="below"||Q==="above"){var $=H.height/u;z+=$+je,N=Math.max(N,H.width/u),U=Q==="below"?($+je)/2:-($+je)/2}else{var X=H.width/u;N+=X+je,z=Math.max(z,H.height/u),G=Q==="right"?(X+je)/2:-(X+je)/2}}}var se=A.backdropColor?ke(A.backdropColor):[255,255,255,255],re=A.backdropShadowColor?ke(A.backdropShadowColor):[0,0,0,128],de=se.map(function(qe){return qe/255}),Se=re.map(function(qe){return qe/255}),Ge=(y=A.backdropShadowBlur)!==null&&y!==void 0?y:12,Me=(_=A.backdropPadding)!==null&&_!==void 0?_:6,Ee=A.backdropBorderColor?ke(A.backdropBorderColor):[0,0,0,0],rs=Ee.map(function(qe){return qe/255}),is=(x=A.backdropBorderWidth)!==null&&x!==void 0?x:0,os=(T=A.backdropCornerRadius)!==null&&T!==void 0?T:0,lr=(R=A.backdropLabelPadding)!==null&&R!==void 0?R:-1,ss=lr<0?Me:lr,ls=(E=rd[(C=A.backdropArea)!==null&&C!==void 0?C:"both"])!==null&&E!==void 0?E:0,us={key:w,nodeIndex:F,label:A.label,labelWidth:N,labelHeight:z,textHeight:k,type:"default",position:A.labelPosition||Re.labelPosition,labelAngle:(D=A.labelAngle)!==null&&D!==void 0?D:0,backdropColor:de,backdropShadowColor:Se,backdropShadowBlur:Ge,backdropPadding:Me,backdropBorderColor:rs,backdropBorderWidth:is,backdropCornerRadius:os,backdropLabelPadding:ss,backdropArea:ls,labelBoxOffset:[G,U]};i.processBackdrop(b,us)}i.invalidateBuffers(),i.render(t)}}},{key:"renderLabelBackgrounds",value:function(t,e){var r=this.internals,i=r.labelBackgroundProgram,o=r.nodeDataCache,s=r.nodeDataTexture,l=ue.nodeLabel.writesPickingThisFrame(this.internals),u=[],d=M(this.displayedNodeLabels),c;try{for(d.s();!(c=d.n()).done;){var f=c.value,h=o[f];!h||h.visibility==="hidden"||e&&h.labelDepth!==e||!l&&!h.labelBackgroundColor||u.push(f)}}catch(F){d.e(F)}finally{d.f()}if(u.length!==0){i.reallocate(u.length);for(var v=0;v<u.length;v++){var p,m,g,b,y=u[v],_=o[y],x=(p=s?.getIndex(y))!==null&&p!==void 0?p:-1;if(!(x<0)){var T=this.measureNodeLabel(_),R=T.width,E=T.height,C=T.textHeight,D=Xe(this.internals.pickingState,"nodeLabel",y)||Xe(this.internals.pickingState,"node",y),P=_.labelBackgroundColor?he(_.labelBackgroundColor):he("transparent"),w={nodeIndex:x,id:Ke(D),color:P,labelWidth:R,labelHeight:E,textHeight:C,positionMode:(m=nt[_.labelPosition||Re.labelPosition])!==null&&m!==void 0?m:0,labelAngle:(g=_.labelAngle)!==null&&g!==void 0?g:0,padding:(b=_.labelBackgroundPadding)!==null&&b!==void 0?b:Mn};i.processLabelBackground(v,w)}}i.invalidateBuffers(),i.render(t)}}},{key:"cacheAttachments",value:function(t){var e=this.internals,r=e.attachmentManager,i=e.pixelRatio,o=e.nodeDataCache,s=e.nodesWithBackdrop,l=e.graph;if(r){var u=M(s),d;try{for(u.s();!(d=u.n()).done;){var c=d.value;if(this.displayedNodeLabels.has(c)){var f=o[c];if(!(!f||f.visibility==="hidden")&&!(t&&f.depth!==t)&&f.labelAttachment){var h=l.getNodeAttributes(c),v=this.measureNodeLabel(f),p=v.width,m=v.height,g={node:c,attributes:h,pixelRatio:i,labelWidth:p,labelHeight:m};r.renderAttachment(c,f.labelAttachment,g)}}}}catch(b){u.e(b)}finally{u.f()}r.regenerateAtlas()}}},{key:"renderAttachments",value:function(t,e){var r=this.internals,i=r.attachmentManager,o=r.attachmentProgram,s=r.nodeDataCache,l=r.nodesWithBackdrop,u=r.pixelRatio,d=r.nodeDataTexture;if(!(!i||!o)){var c=0;o.reallocateAttachments(l.size);var f=M(l),h;try{for(f.s();!(h=f.n()).done;){var v,p,m,g,b=h.value;if(this.displayedNodeLabels.has(b)){var y=s[b];if(!(!y||y.visibility==="hidden")&&!(e&&y.labelDepth!==e)&&y.labelAttachment){var _=i.getEntry(b,y.labelAttachment);if(_){var x=(v=d?.getIndex(b))!==null&&v!==void 0?v:-1;if(!(x<0)){var T=this.measureNodeLabel(y),R=T.width,E=T.height,C=T.textHeight,D=(p=Ci[y.labelAttachmentPlacement||"below"])!==null&&p!==void 0?p:0;o.processAttachment(c,{nodeIndex:x,atlasX:_.x,atlasY:_.y,atlasW:_.width,atlasH:_.height,attachWidth:_.width/u,attachHeight:_.height/u,positionMode:(m=nt[y.labelPosition||Re.labelPosition])!==null&&m!==void 0?m:0,attachmentPlacement:D,labelWidth:R,labelHeight:E,textHeight:C,labelAngle:(g=y.labelAngle)!==null&&g!==void 0?g:0}),c++}}}}}}catch(P){f.e(P)}finally{f.f()}c!==0&&(o.reallocateAttachments(c),i.bindTexture(Bt),o.invalidateBuffers(),o.render(t))}}},{key:"computeDisplayedEdgeLabels",value:function(){var t=this.internals,e=t.graph,r=t.stateManager,i=t.settings,o=t.edgesWithForcedLabels,s=r.getHighlightedNodes(),l=i.edgeLabelAnchors==="allNodes"?new Set(this.edgeAnchorGrid.getLabelsToDisplay(this.internals.getCameraState().ratio,i.labelDensity)):this.displayedNodeLabels,u=r.hovered,d=ad({graph:e,hoveredNode:u?.kind==="node"?u.key:null,displayedNodeLabels:l,highlightedNodes:s});Sa(d,o),this.edgeLabelCandidates=d,this.displayedEdgeLabels=new Set}},{key:"filterEdgeLabelsForDepth",value:function(t){for(var e=this.internals,r=e.graph,i=e.nodeDataCache,o=e.edgeData,s=e.edgeDataTexture,l=[],u=new Set,d=0,c=this.edgeLabelCandidates.length;d<c;d++){var f,h=this.edgeLabelCandidates[d];if(!u.has(h)){u.add(h);var v=r.extremities(h),p=i[v[0]],m=i[v[1]],g=o[(f=s?.getIndex(h))!==null&&f!==void 0?f:-1];!g||!p||!m||g.visibility==="hidden"||g.labelVisibility==="hidden"||p.visibility==="hidden"||m.visibility==="hidden"||t&&g.labelDepth!==t||g.label&&l.push(h)}}return l}},{key:"renderEdgeLabels",value:function(t,e){var r=this.internals,i=r.graph,o=r.nodeDataCache,s=r.edgeData,l=r.primitives,u=r.edgeLabelProgram,d=r.nodeDataTexture,c=r.edgeDataTexture;if(u){var f=this.filterEdgeLabelsForDepth(e),h=M(f),v;try{for(h.s();!(v=h.n()).done;){var p=v.value;this.displayedEdgeLabels.add(p)}}catch(se){h.e(se)}finally{h.f()}if(f.length!==0){if(this.labelsDirty||this.edgeLabelsBufferDepth!==e){var m,g;this.edgeLabelsBufferDepth=e;var b=0,y=M(f),_;try{for(y.s();!(_=y.n()).done;){var x=_.value;b+=s[c.getIndex(x)].label.length}}catch(se){y.e(se)}finally{y.f()}u.reallocate(b);var T=(m=l==null||(g=l.edges)===null||g===void 0||(g=g.label)===null||g===void 0?void 0:g.margin)!==null&&m!==void 0?m:5,R="over",E=0,C=M(f),D;try{for(C.s();!(D=C.n()).done;){var P,w,F,A=D.value,L=i.extremities(A),I=L[0],k=L[1],N=o[I],z=o[k],G=c.getIndex(A),U=s[G],H=d.getIndex(I),Q=d.getIndex(k),$={text:U.label,x:(N.x+z.x)/2,y:(N.y+z.y)/2,size:(P=U.labelSize)!==null&&P!==void 0?P:yn,color:U.labelColor,nodeSize:0,nodeIndex:-1,margin:T,position:(w=U.labelPosition)!==null&&w!==void 0?w:R,hidden:!1,forceLabel:We(U),type:"default",zIndex:(F=U.zIndex)!==null&&F!==void 0?F:0,parentType:"edge",parentKey:A,fontKey:"",labelAngle:0,sourceX:N.x,sourceY:N.y,targetX:z.x,targetY:z.y,sourceSize:N.size,targetSize:z.size,sourceShape:N.shape||"circle",targetShape:z.shape||"circle",edgeSize:U.size,offset:0,edgeAttributes:U,sourceNodeIndex:H,targetNodeIndex:Q,edgeIndex:G},X=u.processEdgeLabel(A,E,$);E+=X}}catch(se){C.e(se)}finally{C.f()}u.invalidateBuffers()}u.render(t)}}}},{key:"renderEdgeLabelBackgrounds",value:function(t,e){var r,i,o=this.internals,s=o.edgeLabelBackgroundProgram,l=o.edgeLabelProgram,u=o.edgeData,d=o.primitives,c=o.edgeDataTexture;if(!(!c||!l||!s)){var f=ue.edgeLabel.writesPickingThisFrame(this.internals),h=(r=d==null||(i=d.edges)===null||i===void 0||(i=i.label)===null||i===void 0?void 0:i.margin)!==null&&r!==void 0?r:5,v="over",p=this.filterEdgeLabelsForDepth(e),m=[],g=M(p),b;try{for(g.s();!(b=g.n()).done;){var y=b.value;!f&&!u[c.getIndex(y)].labelBackgroundColor||m.push(y)}}catch(z){g.e(z)}finally{g.f()}if(m.length!==0){s.reallocate(m.length);for(var _=0;_<m.length;_++){var x,T,R,E,C=m[_],D=c.getIndex(C),P=u[D],w=P.label,F=l.measureLabelAtlasWidth(w),A=(x=P.labelPosition)!==null&&x!==void 0?x:v,L=typeof A=="string"&&(T=id[A])!==null&&T!==void 0?T:0,I=Xe(this.internals.pickingState,"edgeLabel",C)||Xe(this.internals.pickingState,"edge",C),k=P.labelBackgroundColor?he(P.labelBackgroundColor):he("transparent"),N={edgeIndex:D,baseFontSize:(R=P.labelSize)!==null&&R!==void 0?R:yn,totalTextWidth:F,positionMode:L,margin:h,padding:(E=P.labelBackgroundPadding)!==null&&E!==void 0?E:od,color:k,id:Ke(I),edgeAttributes:P};s.processEdgeLabelBackground(_,C,N)}s.invalidateBuffers(),s.render(t)}}}}])})(),ld=(function(){function n(a,t,e,r){q(this,n),S(this,"nodeStates",new Map),S(this,"edgeStates",new Map),S(this,"hovered",null),S(this,"dirtyNodes",new Set),S(this,"dirtyEdges",new Set),S(this,"graphStateChanged",!1),S(this,"graphStateFlagsDirty",!1),S(this,"nodeFlagCounts",{isHovered:0,isHighlighted:0,isDragged:0}),S(this,"hoveredEdgesCount",0),this.scheduleRefresh=a,this.customNodeStateDefaults=t,this.customEdgeStateDefaults=e,this.customGraphStateDefaults=r,this.graphState=ya(r),this.defaultNodeState=Object.freeze(ma(t)),this.defaultEdgeState=Object.freeze(ba(e))}return Y(n,[{key:"getNodeState",value:function(t){t=""+t;var e=this.nodeStates.get(t);return e||(e=ma(this.customNodeStateDefaults),this.nodeStates.set(t,e)),e}},{key:"getEdgeState",value:function(t){t=""+t;var e=this.edgeStates.get(t);return e||(e=ba(this.customEdgeStateDefaults),this.edgeStates.set(t,e)),e}},{key:"peekNodeState",value:function(t){var e;return this.nodeStates.size===0?this.defaultNodeState:(e=this.nodeStates.get(""+t))!==null&&e!==void 0?e:this.defaultNodeState}},{key:"peekEdgeState",value:function(t){var e;return this.edgeStates.size===0?this.defaultEdgeState:(e=this.edgeStates.get(""+t))!==null&&e!==void 0?e:this.defaultEdgeState}},{key:"getGraphState",value:function(){return this.flushGraphStateFlags(),this.graphState}},{key:"getHighlightedNodes",value:function(){var t=new Set,e=M(this.nodeStates),r;try{for(e.s();!(r=e.n()).done;){var i=Z(r.value,2),o=i[0],s=i[1];s.isHighlighted&&t.add(o)}}catch(l){e.e(l)}finally{e.f()}return t}},{key:"setNodeState",value:function(t,e){t=""+t;var r=this.peekNodeState(t);if(ht(r,e)){var i=O(O({},r),e);this.storeNodeState(t,r,i),this.dirtyNodes.add(t),this.updateHoveredNodeTracking(t,r,i),this.graphStateFlagsDirty=!0,this.scheduleRefresh()}}},{key:"setEdgeState",value:function(t,e){t=""+t;var r=this.peekEdgeState(t);if(ht(r,e)){var i=O(O({},r),e);this.storeEdgeState(t,r,i),this.dirtyEdges.add(t),this.updateHoveredEdgeTracking(t,r,i),this.graphStateFlagsDirty=!0,this.scheduleRefresh()}}},{key:"setParallelState",value:function(t,e,r){var i=this.peekEdgeState(t);i.parallelIndex===e&&i.parallelCount===r||this.edgeStates.set(""+t,O(O({},i),{},{parallelIndex:e,parallelCount:r}))}},{key:"setGraphState",value:function(t){if(ht(this.graphState,t)){var e=O(O({},this.graphState),t);e.isIdle=!e.isPanning&&!e.isZooming&&!e.isDragging,this.graphState=e,this.graphStateChanged=!0,this.scheduleRefresh()}}},{key:"setNodesState",value:function(t,e){var r=!1,i=M(t),o;try{for(i.s();!(o=i.n()).done;){var s=o.value;s=""+s;var l=this.peekNodeState(s);if(ht(l,e)){var u=O(O({},l),e);this.storeNodeState(s,l,u),this.dirtyNodes.add(s),this.updateHoveredNodeTracking(s,l,u),r=!0}}}catch(d){i.e(d)}finally{i.f()}r&&(this.graphStateFlagsDirty=!0,this.scheduleRefresh())}},{key:"setEdgesState",value:function(t,e){var r=!1,i=M(t),o;try{for(i.s();!(o=i.n()).done;){var s=o.value;s=""+s;var l=this.peekEdgeState(s);if(ht(l,e)){var u=O(O({},l),e);this.storeEdgeState(s,l,u),this.dirtyEdges.add(s),this.updateHoveredEdgeTracking(s,l,u),r=!0}}}catch(d){i.e(d)}finally{i.f()}r&&(this.graphStateFlagsDirty=!0,this.scheduleRefresh())}},{key:"markNodesDirty",value:function(t){var e=M(t),r;try{for(e.s();!(r=e.n()).done;){var i=r.value;this.dirtyNodes.add(i)}}catch(o){e.e(o)}finally{e.f()}this.scheduleRefresh()}},{key:"removeNode",value:function(t){this.storeNodeState(t,this.peekNodeState(t),this.defaultNodeState),this.nodeStates.delete(t),this.dirtyNodes.delete(t),this.clearHoveredFor("node",t),this.graphStateFlagsDirty=!0,this.scheduleRefresh()}},{key:"removeEdge",value:function(t){this.storeEdgeState(t,this.peekEdgeState(t),this.defaultEdgeState),this.edgeStates.delete(t),this.dirtyEdges.delete(t),this.clearHoveredFor("edge",t),this.graphStateFlagsDirty=!0,this.scheduleRefresh()}},{key:"pruneNodes",value:function(t){var e=M(this.nodeStates.keys()),r;try{for(e.s();!(r=e.n()).done;){var i=r.value;t(i)||this.removeNode(i)}}catch(o){e.e(o)}finally{e.f()}}},{key:"pruneEdges",value:function(t){var e=M(this.edgeStates.keys()),r;try{for(e.s();!(r=e.n()).done;){var i=r.value;t(i)||this.removeEdge(i)}}catch(o){e.e(o)}finally{e.f()}}},{key:"resetParallelStates",value:function(){var t=M(this.edgeStates.keys()),e;try{for(t.s();!(e=t.n()).done;){var r=e.value;this.setParallelState(r,0,1)}}catch(i){t.e(i)}finally{t.f()}}},{key:"clearNodes",value:function(){this.nodeStates.clear(),this.nodeFlagCounts={isHovered:0,isHighlighted:0,isDragged:0},this.dirtyNodes.clear(),this.clearHoveredForKinds(Ya("node")),this.graphStateFlagsDirty=!0,this.scheduleRefresh()}},{key:"clearEdges",value:function(){this.edgeStates.clear(),this.hoveredEdgesCount=0,this.dirtyEdges.clear(),this.clearHoveredForKinds(Ya("edge")),this.graphStateFlagsDirty=!0,this.scheduleRefresh()}},{key:"resetGraphState",value:function(){this.graphState=ya(this.customGraphStateDefaults),this.graphStateChanged=!1,this.graphStateFlagsDirty=!1}},{key:"clearDirtyTracking",value:function(){this.dirtyNodes.clear(),this.dirtyEdges.clear(),this.graphStateChanged=!1}},{key:"setHovered",value:function(t){this.hovered=t}},{key:"clearHoveredFor",value:function(t,e){this.hovered&&this.hovered.key===e&&Ya(t).includes(this.hovered.kind)&&(this.hovered=null)}},{key:"clearHoveredForKinds",value:function(t){this.hovered&&t.includes(this.hovered.kind)&&(this.hovered=null)}},{key:"updateGraphStateFromNodes",value:function(){var t,e=this.nodeFlagCounts.isHovered>0,r=this.nodeFlagCounts.isHighlighted>0,i=this.nodeFlagCounts.isDragged>0;!e&&((t=this.hovered)===null||t===void 0?void 0:t.kind)==="edge"&&(e=!0);var o=!this.graphState.isPanning&&!this.graphState.isZooming&&!i;(this.graphState.hasHovered!==e||this.graphState.hasHighlighted!==r||this.graphState.isDragging!==i||this.graphState.isIdle!==o)&&(this.graphStateChanged=!0),this.graphState=O(O({},this.graphState),{},{hasHovered:e,hasHighlighted:r,isDragging:i,isIdle:o})}},{key:"updateGraphStateFromEdges",value:function(){var t,e=((t=this.hovered)===null||t===void 0?void 0:t.kind)==="node"||this.hoveredEdgesCount>0;this.graphState.hasHovered!==e&&(this.graphStateChanged=!0),this.graphState=O(O({},this.graphState),{},{hasHovered:e})}},{key:"flushGraphStateFlags",value:function(){this.graphStateFlagsDirty&&(this.updateGraphStateFromNodes(),this.updateGraphStateFromEdges(),this.graphStateFlagsDirty=!1)}},{key:"storeNodeState",value:function(t,e,r){var i=this.nodeFlagCounts;!!e.isHovered!=!!r.isHovered&&(i.isHovered+=r.isHovered?1:-1),!!e.isHighlighted!=!!r.isHighlighted&&(i.isHighlighted+=r.isHighlighted?1:-1),!!e.isDragged!=!!r.isDragged&&(i.isDragged+=r.isDragged?1:-1),r!==this.defaultNodeState&&this.nodeStates.set(t,r)}},{key:"storeEdgeState",value:function(t,e,r){!!e.isHovered!=!!r.isHovered&&(this.hoveredEdgesCount+=r.isHovered?1:-1),r!==this.defaultEdgeState&&this.edgeStates.set(t,r)}},{key:"updateHoveredNodeTracking",value:function(t,e,r){var i;if(e.isHovered!==r.isHovered)if(r.isHovered){var o;if(((o=this.hovered)===null||o===void 0?void 0:o.kind)==="node"&&this.hovered.key!==t){var s=this.hovered.key,l=this.peekNodeState(s);this.storeNodeState(s,l,O(O({},l),{},{isHovered:!1})),this.dirtyNodes.add(s)}this.hovered={kind:"node",key:t}}else((i=this.hovered)===null||i===void 0?void 0:i.kind)==="node"&&this.hovered.key===t&&(this.hovered=null)}},{key:"updateHoveredEdgeTracking",value:function(t,e,r){var i;if(e.isHovered!==r.isHovered)if(r.isHovered){var o;if(((o=this.hovered)===null||o===void 0?void 0:o.kind)==="edge"&&this.hovered.key!==t){var s=this.hovered.key,l=this.peekEdgeState(s);this.storeEdgeState(s,l,O(O({},l),{},{isHovered:!1})),this.dirtyEdges.add(s)}this.hovered={kind:"edge",key:t}}else((i=this.hovered)===null||i===void 0?void 0:i.kind)==="edge"&&this.hovered.key===t&&(this.hovered=null)}}])})(),Po=1,Fo=2,ko=3,Io=4;function ud(n,a,t,e){for(var r=e[n[a]].zIndex,i=a+1;i<t&&e[n[i]].zIndex===r;)i++;if(i!==t){var o=Array.from(n.subarray(a,t)).sort(function(s,l){return e[s].zIndex-e[l].zIndex});n.set(o,a)}}var dd=(function(n){function a(t,e){var r,i,o,s=arguments.length>2&&arguments[2]!==void 0?arguments[2]:{};q(this,a),o=ne(this,a),S(o,"nodeReducer",null),S(o,"edgeReducer",null),S(o,"stageCanvas",null),S(o,"mouseLayer",null),S(o,"gestureHint",null),S(o,"extraElements",{}),S(o,"webGLContext",null),S(o,"pickingFrameBuffer",null),S(o,"pickingTexture",null),S(o,"pickingDepthBuffer",null),S(o,"activeListeners",{}),S(o,"nodeVariableEntries",[]),S(o,"edgeVariableEntries",[]),S(o,"edgePathsByName",new Map),S(o,"nodeProgramIndex",{}),S(o,"nodeGraphCoords",{}),S(o,"nodeExtent",{x:[0,1],y:[0,1]}),S(o,"matrix",ce()),S(o,"invMatrix",ce()),S(o,"correctionRatio",1),S(o,"frameId",0),S(o,"customBBox",null),S(o,"gpuTimerExt",void 0),S(o,"activeGpuTimerQuery",null),S(o,"pendingGpuTimerQueries",[]),S(o,"normalizationFunction",Sn({x:[0,1],y:[0,1]})),S(o,"graphToViewportRatio",1),S(o,"pickingState",zu({node:function(L){var I;return(I=o.nodeProgramIndex[L])!==null&&I!==void 0?I:-1},edge:function(L){var I,k,N;return(I=o.edgePositions[(k=(N=o.internals.edgeDataTexture)===null||N===void 0?void 0:N.getIndex(L))!==null&&k!==void 0?k:-1])!==null&&I!==void 0?I:-1}})),S(o,"prevNodeVisibilities",{}),S(o,"width",0),S(o,"height",0),S(o,"autoRescaleFrozen",!1),S(o,"resolvedStageStyle",{}),S(o,"renderFrame",null),S(o,"contextLost",!1),S(o,"pendingProcess","full"),S(o,"needToRefreshState",!1),S(o,"checkEdgesEventsFrame",null),S(o,"edgeStyleAnalysis",bn(void 0)),S(o,"depthLayers",V(gn)),S(o,"customLayerPrograms",new Map),S(o,"nodeShapeSlug",null),S(o,"sdfAtlas",null),S(o,"depthRanges",{nodes:{},edges:{}}),S(o,"depthLayerIndex",new Map),S(o,"edgeIsParallel",[]),S(o,"edgeDepths",[]),S(o,"edgePositions",[]),S(o,"nodeDataByRow",[]);var l=s.primitives,u=s.styles,d=s.settings,c=d===void 0?{}:d,f=s.nodeReducer,h=s.edgeReducer,v=s.customNodeState,p=s.customEdgeState,m=s.customGraphState;o.stateManager=new ld(function(){return o.scheduleStateRefresh()},v,p,m);var g=l??ei;o.nodeReducer=f??null,o.edgeReducer=h??null;var b=si(c);o.depthLayers=(r=g.depthLayers)!==null&&r!==void 0?r:V(gn),An(b);var y=o.installStyles(u,b);if(oi(t),!(e instanceof HTMLElement))throw new Error("Sigma: container should be an html element.");o.container=e,o.edgeGroups=new Nu(t,function(A,L){A.forEach(function(I,k){return o.stateManager.setParallelState(I,k,L)})});var _=new Iu(t,o.viewportToGraph.bind(o),o.setNodesState.bind(o),function(A,L){return o.emit(A,L)});o.nodeBuckets=new vo(o.depthLayers),o.depthLayers.forEach(function(A,L){return o.depthLayerIndex.set(A,L)}),o.initWebGLContext(),o.mouseLayer=ft("div",{position:"absolute",touchAction:"none",userSelect:"none"},{class:"sigma-mouse"}),o.container.appendChild(o.mouseLayer),o.refreshStageStyle();var x=new po(o.webGLContext),T=new Xa(o.webGLContext,{channels:1}),R=new mo(o.webGLContext),E=new Xa(o.webGLContext,{channels:4}),C=o.webGLContext,D=new nd({gl:C,getFrameBuffer:function(){return o.pickingFrameBuffer},getPixelRatio:function(){return o.internals.pixelRatio},getDownSizingRatio:function(){return o.internals.settings.pickingDownSizingRatio},isRenderPending:function(){return o.renderFrame!==null},onIndex:function(L,I){return Mo(o.internals,Eo(o.pickingState,L),I)}}),P=o.initPrograms(g,b),w=g==null||(i=g.nodes)===null||i===void 0?void 0:i.labelAttachments,F=null;return w&&Object.keys(w).length>0&&(F=new go(C,w,function(){return o.scheduleRender()})),o.internals=O(O({nodeDataCache:{},edgeData:[],nodesWithForcedLabels:new Set,nodesWithBackdrop:new Set,edgesWithForcedLabels:new Set,settings:b,primitives:g,pixelRatio:kt(),graph:t,stateManager:o.stateManager,dragManager:_,hoverResolver:D,nodeStyleAnalysis:y,pickingState:o.pickingState},P),{},{attachmentManager:F,nodeDataTexture:x,nodeFrameTexture:T,edgeDataTexture:R,edgeFrameTexture:E,getDimensions:function(){return o.getDimensions()},getGraphDimensions:function(){return o.getGraphDimensions()},getStagePadding:function(){return o.getStagePadding()},getCameraState:function(){return o.camera.getState()},getHitAtPosition:function(L){return o.getHitAtPosition(L)},setNodeState:function(L,I){return o.setNodeState(L,I)},setEdgeState:function(L,I){return o.setEdgeState(L,I)},updateContainerCursor:function(){return o.updateContainerCursor()},scheduleRender:function(){return o.scheduleRender()},viewportToFramedGraph:function(L){return o.viewportToFramedGraph(L)},viewportToGraph:function(L){return o.viewportToGraph(L)},framedGraphToViewport:function(L){return o.framedGraphToViewport(L)},scaleSize:function(L){return o.scaleSize(L)},emit:function(L,I){return o.emit(L,I)}}),o.labelRenderer=new sd(o.internals),o.resize(),o.initializeWebGLLabels(),o.camera=new xo,o.bindCameraHandlers(),o.mouseCaptor=new Cu(o.mouseLayer,o),o.mouseCaptor.setSettings(o.internals.settings),o.touchCaptor=new ku(o.mouseLayer,o),o.touchCaptor.setSettings(o.internals.settings),o.bindEventHandlers(),o.bindGraphHandlers(),o.handleSettingsUpdate(),o.refresh(),o}return ae(a,n),Y(a,[{key:"initializeWebGLLabels",value:function(){this.sdfAtlas=new tt,this.sdfAtlas.registerFont({family:"sans-serif",weight:"normal",style:"normal"})}},{key:"resetWebGLTexture",value:function(){var e=this.webGLContext;if(!this.pickingFrameBuffer)return this;var r=Math.ceil(this.width*this.internals.pixelRatio/this.internals.settings.pickingDownSizingRatio),i=Math.ceil(this.height*this.internals.pixelRatio/this.internals.settings.pickingDownSizingRatio);e.bindFramebuffer(e.FRAMEBUFFER,this.pickingFrameBuffer),this.pickingTexture&&e.deleteTexture(this.pickingTexture);var o=e.createTexture();o&&(e.bindTexture(e.TEXTURE_2D,o),e.texImage2D(e.TEXTURE_2D,0,e.RGBA,r,i,0,e.RGBA,e.UNSIGNED_BYTE,null),e.texParameteri(e.TEXTURE_2D,e.TEXTURE_MIN_FILTER,e.NEAREST),e.texParameteri(e.TEXTURE_2D,e.TEXTURE_MAG_FILTER,e.NEAREST),e.framebufferTexture2D(e.FRAMEBUFFER,e.COLOR_ATTACHMENT0,e.TEXTURE_2D,o,0),this.pickingTexture=o),this.pickingDepthBuffer&&e.deleteRenderbuffer(this.pickingDepthBuffer);var s=e.createRenderbuffer();return s&&(e.bindRenderbuffer(e.RENDERBUFFER,s),e.renderbufferStorage(e.RENDERBUFFER,e.DEPTH_COMPONENT16,r,i),e.framebufferRenderbuffer(e.FRAMEBUFFER,e.DEPTH_ATTACHMENT,e.RENDERBUFFER,s),this.pickingDepthBuffer=s),e.bindFramebuffer(e.FRAMEBUFFER,null),this}},{key:"bindCameraHandlers",value:function(){var e=this;return this.activeListeners.camera=function(){e.refreshMatrices(),e.labelRenderer.labelsDirty=!0,e.scheduleRender()},this.activeListeners.cameraAnimationStart=function(r){var i=r.from,o=r.to;i.ratio!==o.ratio&&e.stateManager.setGraphState({isZooming:!0})},this.activeListeners.cameraAnimationEnd=function(){e.stateManager.setGraphState({isZooming:!1})},this.camera.on("updated",this.activeListeners.camera),this.camera.on("animationStart",this.activeListeners.cameraAnimationStart),this.camera.on("animationEnd",this.activeListeners.cameraAnimationEnd),this}},{key:"unbindCameraHandlers",value:function(){return this.camera.removeListener("updated",this.activeListeners.camera),this.camera.removeListener("animationStart",this.activeListeners.cameraAnimationStart),this.camera.removeListener("animationEnd",this.activeListeners.cameraAnimationEnd),this}},{key:"getHitAtPosition",value:function(e){if(this.contextLost)return null;var r=this.webGLContext;r.bindFramebuffer(r.FRAMEBUFFER,this.pickingFrameBuffer);var i=la(r,this.pickingFrameBuffer,e.x,e.y,this.internals.pixelRatio,this.internals.settings.pickingDownSizingRatio),o=sn.apply(void 0,V(i));return Eo(this.pickingState,o)}},{key:"bindEventHandlers",value:function(){return $u(this.internals,this.mouseCaptor,this.touchCaptor,this.activeListeners),this}},{key:"bindGraphHandlers",value:function(){var e=this;return Vu({graph:this.internals.graph,edgeGroups:this.edgeGroups,updateNode:this.updateNode.bind(this),removeNode:this.removeNode.bind(this),addEdge:this.addEdge.bind(this),updateEdge:this.updateEdge.bind(this),removeEdge:this.removeEdge.bind(this),clearEdgeState:this.clearEdgeState.bind(this),clearNodeState:this.clearNodeState.bind(this),clearEdgeIndices:this.clearEdgeIndices.bind(this),clearNodeIndices:this.clearNodeIndices.bind(this),refresh:this.refresh.bind(this),moveNodes:this.moveNodes.bind(this),scheduleProcess:function(){e.pendingProcess="full",e.scheduleRender()},markNodesDirty:function(i){e.internals.nodeStyleAnalysis.dependency==="graph-state"&&e.stateManager.markNodesDirty(i)}},this.activeListeners),this}},{key:"unbindGraphHandlers",value:function(){ju(this.internals.graph,this.activeListeners)}},{key:"getNodeShapeId",value:function(e){return this.internals.nodeShapeMap&&this.internals.nodeGlobalShapeIds&&e.shape&&e.shape in this.internals.nodeShapeMap?this.internals.nodeGlobalShapeIds[this.internals.nodeShapeMap[e.shape]]:vt(e.shape||"circle")}},{key:"processNodes",value:function(){var e=this,r=this.internals.graph,i=this.internals.settings,o=this.getDimensions(),s=i.autoRescale,l=i.autoRescaleContent,u=this.nodeExtent;if(s===!1){var d=o.width,c=o.height;u={x:[-d/2,d/2],y:[-c/2,c/2]}}else(s!=="once"||!this.autoRescaleFrozen)&&(u=this.computeNodeExtent(),l!=="positions"&&!this.customBBox&&(u=Ku({extent:u,coords:this.nodeGraphCoords,nodeData:this.internals.nodeDataCache,dimensions:o,stagePadding:this.getStagePadding(),zoomToSizeRatioFunction:i.zoomToSizeRatioFunction,itemSizesReference:i.itemSizesReference,minNodeSize:i.minNodeSize,fitLabels:l==="labels",nodeLabelBox:function(U,H){return e.labelRenderer.nodeLabelBox(U,H)}})),s==="once"&&(this.autoRescaleFrozen=!0));this.nodeExtent=u,this.normalizationFunction=Sn(this.customBBox||this.nodeExtent);var f=new xo,h=Fe(f.getState(),o,this.getGraphDimensions(),this.getStagePadding());this.labelRenderer.labelGrid.resizeAndClear(o,i.labelGridCellSize),this.labelRenderer.edgeAnchorGrid.resizeAndClear(o,i.labelGridCellSize);var v=i.renderEdgeLabels&&i.edgeLabelAnchors==="allNodes",p=!1;Vn(this.pickingState,"node");for(var m=r.nodes(),g=0,b=m.length;g<b;g++){var y=m[g],_=this.internals.nodeDataCache[y],x=this.nodeGraphCoords[y];_.x=x.x,_.y=x.y,this.normalizationFunction.applyTo(_),_.visibility!==this.prevNodeVisibilities[y]&&(p=!0),typeof _.label=="string"&&_.visibility!=="hidden"&&_.labelVisibility!=="hidden"&&this.labelRenderer.labelGrid.add(y,_.size,this.framedGraphToViewport(_,{matrix:h})),v&&_.visibility!=="hidden"&&this.labelRenderer.edgeAnchorGrid.add(y,_.size,this.framedGraphToViewport(_,{matrix:h}))}this.labelRenderer.labelGrid.organize(),this.labelRenderer.edgeAnchorGrid.organize(),this.nodeProgram.reallocate(m.length);var T=0;this.depthRanges.nodes={};var R=this.internals.nodeDataCache,E=M(this.depthLayers),C;try{for(E.s();!(C=E.n()).done;){var D=C.value,P=this.nodeBuckets.getSorted(D,function(G){return R[G].zIndex});if(P.length!==0){this.depthRanges.nodes[D]=[{offset:T,count:P.length}];var w=M(P),F;try{for(w.s();!(F=w.n()).done;){var A=F.value;this.addNodeToProgram(A,T++,Ao(this.pickingState,"node",A))}}catch(G){w.e(G)}finally{w.f()}}}}catch(G){E.e(G)}finally{E.f()}this.nodeProgram.invalidateBuffers();for(var L=0,I=m.length;L<I;L++)this.prevNodeVisibilities[m[L]]=this.internals.nodeDataCache[m[L]].visibility;this.labelRenderer.processWebGLLabels(m);var k=M(this.customLayerPrograms.values()),N;try{for(k.s();!(N=k.n()).done;){var z=N.value.program;z.cacheData&&z.cacheData()}}catch(G){k.e(G)}finally{k.f()}return p}},{key:"processEdges",value:function(){var e=this.internals.edgeDataTexture,r=this.internals.edgeData,i=e.getHighWaterMark(),o=this.depthLayers.length;this.edgeProgram.reallocate(e.getCount()),Vn(this.pickingState,"edge");for(var s=new Array(o+1).fill(0),l=0;l<i;l++)r[l]&&s[this.edgeDepths[l]+1]++;for(var u=0;u<o;u++)s[u+1]+=s[u];for(var d=new Uint32Array(s[o]),c=s.slice(0,o),f=0;f<i;f++)r[f]&&(d[c[this.edgeDepths[f]]++]=f);this.depthRanges.edges={};for(var h=0;h<o;h++){var v=s[h],p=s[h+1];if(v!==p){ud(d,v,p,r),this.depthRanges.edges[this.depthLayers[h]]=[{offset:v,count:p-v}];for(var m=v;m<p;m++){var g=d[m],b=Ao(this.pickingState,"edge",e.getKeyAt(g));this.addEdgeToProgram(g,m,b)}}}this.edgeProgram.invalidateBuffers()}},{key:"updateNodeDepthRanges",value:function(e,r,i){var o=this.nodeProgramIndex[e];o!==void 0&&(Aa(this.depthRanges.nodes,r,o),Ra(this.depthRanges.nodes,i,o))}},{key:"updateEdgeDepthRanges",value:function(e,r,i){var o,s=(o=this.edgePositions[e])!==null&&o!==void 0?o:-1;s<0||(Aa(this.depthRanges.edges,r,s),Ra(this.depthRanges.edges,i,s))}},{key:"handleSettingsUpdate",value:function(){var e=this,r=this.internals.settings;return this.camera.minRatio=r.minCameraRatio,this.camera.maxRatio=r.maxCameraRatio,this.camera.enabledZooming=r.enableCameraZooming,this.camera.enabledPanning=r.enableCameraPanning,this.camera.enabledRotation=r.enableCameraRotation,r.cameraPanBoundaries?this.camera.constrainState=function(i){return e.cleanCameraState(i,r.cameraPanBoundaries&&K(r.cameraPanBoundaries)==="object"?r.cameraPanBoundaries:{})}:this.camera.constrainState=null,this.camera.setState(this.camera.getState()),this.mouseLayer.style.touchAction=r.gestureTarget==="graph"?"none":r.gestureTarget==="shared"?"pan-x pan-y":"auto",r.gestureTarget!=="shared"&&this.gestureHint&&(this.gestureHint.kill(),this.gestureHint=null),this.mouseCaptor.setSettings(this.internals.settings),this.touchCaptor.setSettings(this.internals.settings),this}},{key:"cleanCameraState",value:function(e){var r=arguments.length>1&&arguments[1]!==void 0?arguments[1]:{},i=r.tolerance,o=i===void 0?0:i,s=r.boundaries,l=O({},e),u=s||this.nodeExtent,d=Z(u.x,2),c=d[0],f=d[1],h=Z(u.y,2),v=h[0],p=h[1],m=[this.graphToViewport({x:c,y:v},{cameraState:e}),this.graphToViewport({x:f,y:v},{cameraState:e}),this.graphToViewport({x:c,y:p},{cameraState:e}),this.graphToViewport({x:f,y:p},{cameraState:e})],g=1/0,b=-1/0,y=1/0,_=-1/0;m.forEach(function(A){var L=A.x,I=A.y;g=Math.min(g,L),b=Math.max(b,L),y=Math.min(y,I),_=Math.max(_,I)});var x=b-g,T=_-y,R=this.getDimensions(),E=R.width,C=R.height,D=0,P=0;if(x>=E?b<E-o?D=b-(E-o):g>o&&(D=g-o):b>E+o?D=b-(E+o):g<-o&&(D=g+o),T>=C?_<C-o?P=_-(C-o):y>o&&(P=y-o):_>C+o?P=_-(C+o):y<-o&&(P=y+o),D||P){var w=this.viewportToFramedGraph({x:0,y:0},{cameraState:e}),F=this.viewportToFramedGraph({x:D,y:P},{cameraState:e});D=F.x-w.x,P=F.y-w.y,l.x+=D,l.y+=P}return l}},{key:"refreshMatrices",value:function(){var e=this.camera.getState(),r=this.getDimensions(),i=this.getGraphDimensions(),o=this.getStagePadding();this.matrix=Fe(e,r,i,o),this.invMatrix=Fe(e,r,i,o,!0),this.correctionRatio=sa(this.matrix,e,r),this.graphToViewportRatio=this.getGraphToViewportRatio()}},{key:"processData",value:function(){var e;this.emit("beforeProcess"),(e=this.internals.attachmentManager)===null||e===void 0||e.clear();var r=Mu(this.pickingState),i=this.processNodes(),o=this.pickingState.keys.node.length!==r.keys.node.length;(this.pendingProcess==="full"||i||o)&&this.processEdges(),Gu(this.pickingState,this.internals),Ou(r,this.pickingState)||this.internals.hoverResolver.invalidate(),this.pendingProcess="none",this.emit("afterProcess")}},{key:"render",value:function(){var e=this;if(this.contextLost)return this;this.emit("beforeRender");var r=function(){return e.internals.hoverResolver.frameRendered(),e.emit("afterRender"),e};if(this.renderFrame&&(cancelAnimationFrame(this.renderFrame),this.renderFrame=null),this.resize(),(this.pendingProcess!=="none"||this.needToRefreshState)&&(this.labelRenderer.labelsDirty=!0),this.pendingProcess!=="none"&&this.processData(),this.needToRefreshState&&this.refreshState(),this.needToRefreshState=!1,this.stateManager.clearDirtyTracking(),this.pendingProcess!=="none"&&this.processData(),this.clear(),this.resetWebGLTexture(),!this.internals.graph.order)return r();var i=this.mouseCaptor,o=this.camera.isAnimating()||i.isMoving||i.draggedEvents||i.currentWheelDirection;if(this.refreshMatrices(),this.frameId++,this.internals.settings.renderEdgeLabels&&!this.internals.edgeLabelProgram){var s=this.createEdgeLabelPrograms(),l=s.labelProgram,u=s.labelBackgroundProgram;this.internals.edgeLabelProgram=l,this.internals.edgeLabelBackgroundProgram=u}var d=this.internals.settings.DEBUG_logRenderStats?this.getDebugPrograms():null;d&&d.forEach(function(X){return X.resetDebugStats()}),this.internals.settings.DEBUG_gpuTimerQueries&&this.beginGpuTimerQuery(),this.internals.nodeFrameTexture.ensureCapacity(this.internals.nodeDataTexture.getCapacity()),this.internals.edgeFrameTexture.ensureCapacity(this.internals.edgeDataTexture.getCapacity());var c=this.getRenderParams(),f=ue.edge.writesPickingThisFrame(this.internals)?c:O(O({},c),{},{pickingFrameBuffer:null});this.labelRenderer.resetFrame();var h=this.webGLContext,v=Math.ceil(this.width*this.internals.pixelRatio/this.internals.settings.pickingDownSizingRatio),p=Math.ceil(this.height*this.internals.pixelRatio/this.internals.settings.pickingDownSizingRatio);if(h.bindFramebuffer(h.FRAMEBUFFER,this.pickingFrameBuffer),h.viewport(0,0,v,p),h.clear(h.COLOR_BUFFER_BIT|h.DEPTH_BUFFER_BIT),h.bindFramebuffer(h.FRAMEBUFFER,null),h.viewport(0,0,this.width*this.internals.pixelRatio,this.height*this.internals.pixelRatio),h.clear(h.COLOR_BUFFER_BIT|h.DEPTH_BUFFER_BIT),this.internals.nodeDataTexture.upload(),this.internals.edgeDataTexture.upload(),this.nodeProgram.uploadLayerTexture(),this.edgeProgram.uploadAttributeTexture(),this.emit("afterTexturesUpload"),this.internals.nodeDataTexture.bind(ko),this.internals.edgeDataTexture.bind(Io),this.edgeFramePass.run(c,this.internals.edgeFrameTexture,this.internals.edgeDataTexture.getHighWaterMark(),this.edgeProgram.getAttributeTexture(),this.nodeProgram.getAttributeTexture()),this.internals.edgeFrameTexture.bind(Po),this.internals.settings.renderLabels){this.labelRenderer.computeDisplayedNodeLabels();var m=this.labelRenderer.buildFramePassPoints(),g=m.data,b=m.count;this.nodeFramePass.run(g,b,this.internals.nodeFrameTexture,c,this.nodeProgram.getAttributeTexture()),this.internals.nodeFrameTexture.bind(Fo)}this.internals.settings.renderEdgeLabels&&this.labelRenderer.computeDisplayedEdgeLabels();var y=M(this.customLayerPrograms.values()),_;try{for(y.s();!(_=y.n()).done;){var x=_.value.program;x.preRender&&x.preRender(c)}}catch(X){y.e(X)}finally{y.f()}h.bindFramebuffer(h.FRAMEBUFFER,null),h.viewport(0,0,this.width*this.internals.pixelRatio,this.height*this.internals.pixelRatio),h.blendFunc(h.ONE,h.ONE_MINUS_SRC_ALPHA);var T=!this.internals.settings.hideLabelsOnMove||!o,R=M(this.depthLayers),E;try{for(R.s();!(E=R.n()).done;){var C=E.value,D=M(this.customLayerPrograms.values()),P;try{for(D.s();!(P=D.n()).done;){var w=P.value;w.depth===C&&w.program.render(c)}}catch(X){D.e(X)}finally{D.f()}var F=this.depthRanges.edges[C];if(F&&(!this.internals.settings.hideEdgesOnMove||!o)){var A=M(F),L;try{for(A.s();!(L=A.n()).done;){var I=L.value,k=I.offset,N=I.count;N>0&&this.edgeProgram.render(f,k,N)}}catch(X){A.e(X)}finally{A.f()}}this.internals.settings.renderEdgeLabels&&T&&(this.labelRenderer.renderEdgeLabelBackgrounds(ue.edgeLabel.writesPickingThisFrame(this.internals)?c:O(O({},c),{},{pickingFrameBuffer:null}),C),this.labelRenderer.renderEdgeLabels(c,C)),this.labelRenderer.cacheAttachments(C),this.labelRenderer.renderBackdrops(O(O({},c),{},{pickingFrameBuffer:null}),C);var z=this.depthRanges.nodes[C];if(z){var G=M(z),U;try{for(G.s();!(U=G.n()).done;){var H=U.value,Q=H.offset,$=H.count;$>0&&this.nodeProgram.render(c,Q,$)}}catch(X){G.e(X)}finally{G.f()}}T&&(this.labelRenderer.renderAttachments(O(O({},c),{},{pickingFrameBuffer:null}),C),this.labelRenderer.renderLabelBackgrounds(ue.nodeLabel.writesPickingThisFrame(this.internals)?c:O(O({},c),{},{pickingFrameBuffer:null}),C),this.internals.settings.renderLabels&&this.labelRenderer.renderWebGLLabels(c,C))}}catch(X){R.e(X)}finally{R.f()}return this.labelRenderer.labelsDirty=!1,this.internals.settings.DEBUG_displayPickingLayer&&(h.bindFramebuffer(h.READ_FRAMEBUFFER,this.pickingFrameBuffer),h.bindFramebuffer(h.DRAW_FRAMEBUFFER,null),h.blitFramebuffer(0,0,v,p,0,0,this.width*this.internals.pixelRatio,this.height*this.internals.pixelRatio,h.COLOR_BUFFER_BIT,h.NEAREST)),this.internals.settings.DEBUG_gpuTimerQueries&&this.endGpuTimerQuery(),this.pollGpuTimerQueries(),d&&this.logRenderStats(d),r()}},{key:"getDebugPrograms",value:function(){return[this.nodeProgram,this.edgeProgram,this.internals.labelProgram,this.internals.edgeLabelProgram,this.internals.edgeLabelBackgroundProgram,this.internals.backdropProgram,this.internals.labelBackgroundProgram,this.internals.attachmentProgram].filter(function(e){return e!==null})}},{key:"logRenderStats",value:function(e){var r={},i=M(e),o;try{for(i.s();!(o=i.n()).done;){var s=o.value;r[s.constructor.name]=O({},s.debugStats)}}catch(l){i.e(l)}finally{i.f()}console.log("[sigma] DEBUG_logRenderStats: frame #".concat(this.frameId)),console.table(r)}},{key:"getGpuTimerExtension",value:function(){return this.gpuTimerExt===void 0&&(this.gpuTimerExt=this.webGLContext.getExtension("EXT_disjoint_timer_query_webgl2"),this.gpuTimerExt||console.warn("Sigma: DEBUG_gpuTimerQueries is enabled, but this browser/driver doesn't support EXT_disjoint_timer_query_webgl2.")),this.gpuTimerExt}},{key:"beginGpuTimerQuery",value:function(){var e=this.getGpuTimerExtension();if(e){var r=this.webGLContext,i=r.createQuery();i&&(r.beginQuery(e.TIME_ELAPSED_EXT,i),this.activeGpuTimerQuery=i)}}},{key:"endGpuTimerQuery",value:function(){!this.gpuTimerExt||!this.activeGpuTimerQuery||(this.webGLContext.endQuery(this.gpuTimerExt.TIME_ELAPSED_EXT),this.pendingGpuTimerQueries.push({query:this.activeGpuTimerQuery,frameId:this.frameId}),this.activeGpuTimerQuery=null)}},{key:"pollGpuTimerQueries",value:function(){if(this.pendingGpuTimerQueries.length!==0){var e=this.webGLContext,r=this.gpuTimerExt;if(!r){this.pendingGpuTimerQueries.forEach(function(c){var f=c.query;return e.deleteQuery(f)}),this.pendingGpuTimerQueries=[];return}var i=e.getParameter(r.GPU_DISJOINT_EXT),o=[],s=M(this.pendingGpuTimerQueries),l;try{for(s.s();!(l=s.n()).done;){var u=l.value;if(!e.getQueryParameter(u.query,e.QUERY_RESULT_AVAILABLE)){o.push(u);continue}if(!i){var d=e.getQueryParameter(u.query,e.QUERY_RESULT);console.log("[sigma] DEBUG_gpuTimerQueries: frame #".concat(u.frameId," GPU time = ").concat((d/1e6).toFixed(2),"ms"))}e.deleteQuery(u.query)}}catch(c){s.e(c)}finally{s.f()}this.pendingGpuTimerQueries=o}}},{key:"postEvaluateNode",value:function(e,r,i){var o=e;o.x===void 0&&(o.x=r.x),o.y===void 0&&(o.y=r.y),e.highlighted=i.isHighlighted;for(var s=0,l=this.nodeVariableEntries.length;s<l;s++){var u,d,c=Z(this.nodeVariableEntries[s],2),f=c[0],h=c[1];o[f]=(u=(d=o[f])!==null&&d!==void 0?d:r[f])!==null&&u!==void 0?u:h.default}}},{key:"addNode",value:function(e){var r=arguments.length>1&&arguments[1]!==void 0?arguments[1]:this.internals.graph.getNodeAttributes(e),i=this.stateManager.peekNodeState(e),o=this.nodeStyle(r,i,this.stateManager.graphState,this.internals.graph,this.internals.nodeDataCache[e]);if(this.postEvaluateNode(o,r,i),this.nodeReducer){var s=this.nodeReducer(e,o,r,i,this.stateManager.graphState,this.internals.graph);o=O(O({},o),s)}if(typeof o.x!="number"||typeof o.y!="number")throw new Error('Sigma: could not find a valid position (x, y) for node "'.concat(e,'". ')+"Provide coordinates via node attributes, styles, or a nodeReducer.");this.internals.nodeShapeMap?(!o.shape||!(o.shape in this.internals.nodeShapeMap))&&(o.shape=Object.keys(this.internals.nodeShapeMap)[0]):this.nodeShapeSlug&&(o.shape=this.nodeShapeSlug),this.internals.nodeDataCache[e]=o,this.nodeDataByRow[this.internals.nodeDataTexture.allocate(e)]=o,this.nodeGraphCoords[e]={x:o.x,y:o.y},et(this.internals.nodesWithForcedLabels,e,We(o)),et(this.internals.nodesWithBackdrop,e,Ea(o)),this.nodeBuckets.set(e,o.depth)}},{key:"updateNode",value:function(e){this.addNode(e);var r=this.internals.nodeDataCache[e];this.normalizationFunction.applyTo(r)}},{key:"moveNodes",value:function(e,r){var i=this.internals.nodeStyleAnalysis,o=i.dependency,s=i.xAttribute,l=i.yAttribute,u=i.positionsFromAttributes;if(!u||o==="graph-state"||!r.every(function(g){return g===s||g===l}))return!1;for(var d=this.internals.graph,c=0,f=e.length;c<f;c++){var h=""+e[c],v=d.getNodeAttributes(h),p=v[s],m=v[l];typeof p=="number"&&typeof m=="number"?this.nodeGraphCoords[h]={x:p,y:m}:this.updateNode(h)}return this.pendingProcess==="none"&&(this.pendingProcess="nodes"),this.scheduleRender(),!0}},{key:"removeNode",value:function(e){Ro(this.pickingState,"node",e),this.nodeBuckets.remove(e),delete this.internals.nodeDataCache[e],delete this.nodeGraphCoords[e],delete this.nodeProgramIndex[e];var r=this.internals.nodeDataTexture.getIndex(e);r>=0&&(this.nodeDataByRow[r]=void 0),this.internals.nodeDataTexture.free(e),this.internals.dragManager.removeNode(e),this.stateManager.removeNode(e),this.internals.nodesWithForcedLabels.delete(e),this.internals.nodesWithBackdrop.delete(e)}},{key:"postEvaluateEdge",value:function(e,r){for(var i=e,o=0,s=this.edgeVariableEntries.length;o<s;o++){var l,u,d=Z(this.edgeVariableEntries[o],2),c=d[0],f=d[1];i[c]=(l=(u=i[c])!==null&&u!==void 0?u:r[c])!==null&&l!==void 0?l:f.default}}},{key:"applyEdgeSpread",value:function(e,r,i){var o;if(!(i.parallelCount<=1)){var s=this.internals.graph.source(e),l=this.internals.graph.target(e),u=s===l,d=u?r.selfLoopPath||r.path:r.parallelPath||r.path,c=d?this.edgePathsByName.get(d):void 0;if(c!=null&&c.spread){var f=(o=r.parallelSpread)!==null&&o!==void 0?o:.25,h=c.spread.compute(i.parallelIndex,i.parallelCount,f);!u&&this.internals.graph.isDirected(e)&&s>l&&(h=-h),r[c.spread.variable]=h}}}},{key:"addEdge",value:function(e){var r=arguments.length>1&&arguments[1]!==void 0?arguments[1]:this.internals.graph.getEdgeAttributes(e),i=arguments.length>2&&arguments[2]!==void 0?arguments[2]:this.allocateEdge(e,this.internals.graph.source(e),this.internals.graph.target(e)),o=this.stateManager.peekEdgeState(e),s=this.edgeStyle(r,o,this.stateManager.graphState,this.internals.graph);if(this.postEvaluateEdge(s,r),this.edgeReducer){var l=this.edgeReducer(e,s,r,o,this.stateManager.graphState,this.internals.graph);s=O(O({},s),l)}this.applyEdgeSpread(e,s,o);var u=this.getDepthLayerIndex(s.depth);this.internals.edgeData[i]=s,this.edgeIsParallel[i]=o.parallelCount>1,this.edgeDepths[i]=u,et(this.internals.edgesWithForcedLabels,e,We(s))}},{key:"addAllEdges",value:function(){var e=this,r=this.internals.graph,i=this.internals.edgeDataTexture,o=this.internals.nodeDataTexture.getHighWaterMark(),s=new Float64Array(r.size);r.forEachEdge(function(u,d,c,f){var h=e.allocateEdge(u,c,f),v=i.getSourceIndex(h),p=i.getTargetIndex(h);s[h]=v<p?v*o+p:p*o+v}),this.stateManager.resetParallelStates(),this.edgeGroups.rebuild(s,function(u){return i.getKeyAt(u)});var l=0;r.forEachEdge(function(u,d){return e.addEdge(u,d,l++)})}},{key:"allocateEdge",value:function(e,r,i){var o=this.internals.edgeDataTexture,s=this.internals.nodeDataTexture,l=o.allocate(e);return o.setExtremities(l,s.getIndex(r),s.getIndex(i)),l}},{key:"getDepthLayerIndex",value:function(e){var r=this.depthLayerIndex.get(e);if(r===void 0)throw new Error('Sigma: "'.concat(e,'" is not a declared depth layer'));return r}},{key:"updateEdge",value:function(e){this.addEdge(e)}},{key:"removeEdge",value:function(e){Ro(this.pickingState,"edge",e);var r=this.internals.edgeDataTexture.getIndex(e);r>=0&&(this.internals.edgeData[r]=void 0,this.edgePositions[r]=-1),this.internals.edgeDataTexture.free(e),this.stateManager.removeEdge(e),this.internals.edgesWithForcedLabels.delete(e)}},{key:"clearNodeIndices",value:function(){var e;this.labelRenderer.resetLabelGrid(),this.autoRescaleFrozen||(this.nodeExtent={x:[0,1],y:[0,1]}),this.internals.nodeDataCache={},this.nodeGraphCoords={},this.nodeProgramIndex={},this.nodeDataByRow=[],(e=this.internals.nodeDataTexture)===null||e===void 0||e.clear(),this.internals.nodesWithForcedLabels.clear(),this.internals.nodesWithBackdrop.clear(),this.prevNodeVisibilities={},this.nodeBuckets.clearAll(),this.depthRanges.nodes={}}},{key:"clearEdgeIndices",value:function(){var e;this.internals.edgeData=[],this.edgeIsParallel=[],this.edgeDepths=[],this.edgePositions=[],(e=this.internals.edgeDataTexture)===null||e===void 0||e.clear(),this.internals.edgesWithForcedLabels.clear(),this.depthRanges.edges={},this.edgeGroups.clear()}},{key:"clearIndices",value:function(){this.clearEdgeIndices(),this.clearNodeIndices()}},{key:"clearNodeState",value:function(){this.labelRenderer.resetFrame(),this.internals.nodesWithBackdrop.clear(),this.internals.dragManager.clear(),this.autoRescaleFrozen=!1,this.stateManager.clearNodes(),Vn(this.pickingState,"node")}},{key:"clearEdgeState",value:function(){this.labelRenderer.clearEdgeLabels(),this.stateManager.clearEdges(),Vn(this.pickingState,"edge")}},{key:"clearState",value:function(){this.clearEdgeState(),this.clearNodeState(),this.stateManager.resetGraphState()}},{key:"addNodeToProgram",value:function(e,r){var i,o=arguments.length>2&&arguments[2]!==void 0?arguments[2]:Xe(this.pickingState,"node",e),s=this.internals.nodeDataCache[e];bt((i=this.internals.nodeDataTexture).updateNode,i,[e,s.x,s.y,s.size,this.getNodeShapeId(s)].concat(V(Tn(s)),[s.color]));var l=this.internals.nodeDataTexture.getIndex(e);this.nodeProgram.process(o,r,s,l),this.nodeProgramIndex[e]=r}},{key:"addEdgeToProgram",value:function(e,r,i){var o=this.internals.edgeData[e],s=this.internals.edgeDataTexture,l=s.getSourceIndex(e),u=s.getTargetIndex(e),d=l===u,c=this.edgeProgram.resolveEdgeIds(o,d,!d&&this.edgeIsParallel[e]),f=c.pathId,h=c.headId,v=c.tailId,p=c.headLengthRatio,m=c.tailLengthRatio;s.updateEdge(e,o.size,p,m,f,h,v),this.edgeProgram.process(i,r,this.nodeDataByRow[l],this.nodeDataByRow[u],o,e),this.edgePositions[e]=r}},{key:"getRenderParams",value:function(){return{frameId:this.frameId,matrix:this.matrix,invMatrix:this.invMatrix,width:this.width,height:this.height,pixelRatio:this.internals.pixelRatio,zoomRatio:this.camera.ratio,cameraAngle:this.camera.angle,sizeRatio:1/this.scaleSize(),correctionRatio:this.correctionRatio,downSizingRatio:this.internals.settings.pickingDownSizingRatio,minEdgeThickness:this.internals.settings.minEdgeThickness,minNodeSize:this.internals.settings.minNodeSize,antiAliasingFeather:this.internals.settings.antiAliasingFeather,nodePickingPadding:this.internals.settings.nodePickingPadding,edgePickingPadding:this.internals.settings.edgePickingPadding,labelPickingPadding:this.internals.settings.labelPickingPadding,nodeDataTextureUnit:ko,nodeDataTextureWidth:this.internals.nodeDataTexture.getTextureWidth(),nodeFrameTextureUnit:Fo,nodeFrameTextureWidth:this.internals.nodeFrameTexture.getTextureWidth(),edgeDataTextureUnit:Io,edgeDataTextureWidth:this.internals.edgeDataTexture.getTextureWidth(),edgeFrameTextureUnit:Po,edgeFrameTextureWidth:this.internals.edgeFrameTexture.getTextureWidth(),pickingFrameBuffer:this.pickingFrameBuffer,labelPixelSnapping:this.internals.settings.labelPixelSnapping?1:0}}},{key:"getStagePadding",value:function(){var e=this.internals.settings,r=e.stagePadding,i=e.autoRescale;return i&&r||0}},{key:"getLayerElement",value:function(e){if(e==="mouse")return this.mouseLayer;var r=this.extraElements[e];if(!r)throw new Error('Sigma: layer "'.concat(e,'" does not exist'));return r}},{key:"initWebGLContext",value:function(){var e=this,r=this.createWebGLContext("stage");this.stageCanvas=this.extraElements.stage,this.webGLContext=r,this.stageCanvas.addEventListener("webglcontextlost",function(i){e.webGLContext&&(i.preventDefault(),e.contextLost=!0,e.renderFrame&&(cancelAnimationFrame(e.renderFrame),e.renderFrame=null),e.gpuTimerExt=void 0,e.activeGpuTimerQuery=null,e.pendingGpuTimerQueries=[],e.emit("webglContextLost"))}),this.stageCanvas.addEventListener("webglcontextrestored",function(){requestAnimationFrame(function(){e.webGLContext&&!e.webGLContext.isContextLost()&&e.restoreWebGLContext()})}),this.initPickingFramebuffer()}},{key:"initPickingFramebuffer",value:function(){var e=this.webGLContext,r=e.createFramebuffer();if(!r)throw new Error("Sigma: cannot create picking frame buffer");e.bindFramebuffer(e.FRAMEBUFFER,r);var i=e.createTexture();if(!i)throw new Error("Sigma: cannot create picking texture");e.bindTexture(e.TEXTURE_2D,i),e.texImage2D(e.TEXTURE_2D,0,e.RGBA,1,1,0,e.RGBA,e.UNSIGNED_BYTE,null),e.texParameteri(e.TEXTURE_2D,e.TEXTURE_MIN_FILTER,e.NEAREST),e.texParameteri(e.TEXTURE_2D,e.TEXTURE_MAG_FILTER,e.NEAREST),e.texParameteri(e.TEXTURE_2D,e.TEXTURE_WRAP_S,e.CLAMP_TO_EDGE),e.texParameteri(e.TEXTURE_2D,e.TEXTURE_WRAP_T,e.CLAMP_TO_EDGE),e.framebufferTexture2D(e.FRAMEBUFFER,e.COLOR_ATTACHMENT0,e.TEXTURE_2D,i,0);var o=e.createRenderbuffer();if(!o)throw new Error("Sigma: cannot create picking depth buffer");if(e.bindRenderbuffer(e.RENDERBUFFER,o),e.renderbufferStorage(e.RENDERBUFFER,e.DEPTH_COMPONENT16,1,1),e.framebufferRenderbuffer(e.FRAMEBUFFER,e.DEPTH_ATTACHMENT,e.RENDERBUFFER,o),e.checkFramebufferStatus(e.FRAMEBUFFER)!==e.FRAMEBUFFER_COMPLETE)throw new Error("Sigma: picking framebuffer is not complete");e.bindFramebuffer(e.FRAMEBUFFER,null),this.pickingFrameBuffer=r,this.pickingTexture=i,this.pickingDepthBuffer=o}},{key:"initPrograms",value:function(e,r){var i=this,o=this.webGLContext,s=so(o,this.pickingFrameBuffer,i,e?.nodes,r.antialiasNodes),l=s.nodeProgram,u=s.labelProgram,d=s.backdropProgram,c=s.labelBackgroundProgram,f=s.attachmentProgram,h=s.framePass,v=s.shapeSlug,p=s.shapeNameToIndex,m=s.shapeGlobalIds,g=s.variables;this.nodeProgram=l,this.nodeFramePass=h,this.nodeVariableEntries=Object.entries(g),v&&(this.nodeShapeSlug=v);var b=lo(o,this.pickingFrameBuffer,i,e?.edges,r.antialiasEdges,e?.nodes),y=b.edgeProgram,_=b.createLabelPrograms,x=b.framePass,T=b.variables,R=b.paths;return this.createEdgeLabelPrograms=_,this.edgeProgram=y,this.edgeFramePass=x,this.edgeVariableEntries=Object.entries(T),this.edgePathsByName=new Map(R.map(function(E){return[E.name,E]})),{labelProgram:u,edgeLabelProgram:null,edgeLabelBackgroundProgram:null,backdropProgram:d,labelBackgroundProgram:c,attachmentProgram:f,nodeShapeMap:p??null,nodeGlobalShapeIds:m??null}}},{key:"restoreWebGLContext",value:function(){var e,r,i,o,s,l=this.internals;this.initPickingFramebuffer(),(e=l.nodeDataTexture)===null||e===void 0||e.restore(),(r=l.nodeFrameTexture)===null||r===void 0||r.restore(),(i=l.edgeDataTexture)===null||i===void 0||i.restore(),(o=l.edgeFrameTexture)===null||o===void 0||o.restore(),(s=l.attachmentManager)===null||s===void 0||s.restore(),l.hoverResolver.reset(),Object.assign(l,this.initPrograms(l.primitives,l.settings));var u=M(this.customLayerPrograms.values()),d;try{for(u.s();!(d=u.n()).done;){var c=d.value;c.program.kill(),c.program=c.factory(this.webGLContext)}}catch(f){u.e(f)}finally{u.f()}this.contextLost=!1,this.emit("webglContextRestored"),this.refresh()}},{key:"createLayer",value:function(e,r){var i=arguments.length>2&&arguments[2]!==void 0?arguments[2]:{};if(this.extraElements[e])throw new Error('Sigma: a layer named "'.concat(e,'" already exists'));var o=ft(r,{position:"absolute"},{class:"sigma-".concat(e)});return i.style&&Object.assign(o.style,i.style),this.extraElements[e]=o,"beforeLayer"in i&&i.beforeLayer?this.getLayerElement(i.beforeLayer).before(o):"afterLayer"in i&&i.afterLayer?this.getLayerElement(i.afterLayer).after(o):this.container.appendChild(o),o}},{key:"createCanvas",value:function(e){var r=arguments.length>1&&arguments[1]!==void 0?arguments[1]:{};return this.createLayer(e,"canvas",r)}},{key:"createWebGLContext",value:function(e){var r=arguments.length>1&&arguments[1]!==void 0?arguments[1]:{},i=this.createCanvas(e,r);r.hidden&&i.remove();var o=i.getContext("webgl2",O({preserveDrawingBuffer:!1,antialias:!1,depth:!0},r));if(!o)throw new Error("Sigma: WebGL 2 is not supported by your browser. Please use a modern browser (Chrome 56+, Firefox 51+, Safari 15+, Edge 79+).");return o.blendFunc(o.ONE,o.ONE_MINUS_SRC_ALPHA),o}},{key:"killLayer",value:function(e){if(e==="stage"||e==="mouse")throw new Error('Sigma: cannot kill built-in layer "'.concat(e,'"'));var r=this.extraElements[e];if(!r)throw new Error("Sigma: cannot kill layer ".concat(e,", which does not exist"));return r.remove(),delete this.extraElements[e],this}},{key:"getWebGLContext",value:function(){if(!this.webGLContext)throw new Error("Sigma: WebGL context is not available");return this.webGLContext}},{key:"getNodeDataTexture",value:function(){if(!this.internals.nodeDataTexture)throw new Error("Sigma: node data texture is not available");return this.internals.nodeDataTexture}},{key:"getNormalizationFunction",value:function(){return this.normalizationFunction}},{key:"addCustomLayerProgram",value:function(e,r,i){var o;if(!this.depthLayers.includes(r))throw new Error('Sigma: cannot add custom layer program at depth "'.concat(r,'", ')+"it must be declared in primitives.depthLayers. Current layers: ".concat(this.depthLayers.join(", ")));(o=this.customLayerPrograms.get(e))===null||o===void 0||o.program.kill();var s=i(this.webGLContext);return this.customLayerPrograms.set(e,{depth:r,factory:i,program:s}),s.cacheData&&s.cacheData(),this.scheduleRender(),this}},{key:"removeCustomLayerProgram",value:function(e){var r=this.customLayerPrograms.get(e);return r&&(r.program.kill(),this.customLayerPrograms.delete(e),this.scheduleRender()),this}},{key:"getCamera",value:function(){return this.camera}},{key:"setCamera",value:function(e){return this.camera.cancelAnimation(),this.unbindCameraHandlers(),this.camera=e,this.bindCameraHandlers(),this.scheduleRender(),this}},{key:"getContainer",value:function(){return this.container}},{key:"getGraph",value:function(){return this.internals.graph}},{key:"setGraph",value:function(e){if(e===this.internals.graph)return this;for(var r=this.internals.dragManager,i=0,o=[r.pendingNode,(s=r.session)===null||s===void 0?void 0:s.node];i<o.length;i++){var s,l=o[i];l&&!e.hasNode(l)&&r.removeNode(l)}return this.stateManager.pruneNodes(function(u){return e.hasNode(u)}),this.stateManager.pruneEdges(function(u){return e.hasEdge(u)}),this.unbindGraphHandlers(),this.checkEdgesEventsFrame!==null&&(cancelAnimationFrame(this.checkEdgesEventsFrame),this.checkEdgesEventsFrame=null),this.internals.graph=e,this.edgeGroups.graph=e,r.graph=e,this.autoRescaleFrozen=!1,this.bindGraphHandlers(),this.refresh(),this}},{key:"getMouseCaptor",value:function(){return this.mouseCaptor}},{key:"getTouchCaptor",value:function(){return this.touchCaptor}},{key:"getDimensions",value:function(){return{width:this.width,height:this.height}}},{key:"getGraphDimensions",value:function(){var e=this.customBBox||this.nodeExtent;return{width:e.x[1]-e.x[0]||1,height:e.y[1]-e.y[0]||1}}},{key:"getNodeDisplayData",value:function(e){var r=this.internals.nodeDataCache[e];return r?Object.assign({},r):void 0}},{key:"getEdgeDisplayData",value:function(e){var r,i,o=this.internals.edgeData[(r=(i=this.internals.edgeDataTexture)===null||i===void 0?void 0:i.getIndex(""+e))!==null&&r!==void 0?r:-1];return o?Object.assign({},o):void 0}},{key:"getNodeState",value:function(e){return this.stateManager.getNodeState(e)}},{key:"getEdgeState",value:function(e){return this.stateManager.getEdgeState(e)}},{key:"getGraphState",value:function(){return this.stateManager.getGraphState()}},{key:"setNodeState",value:function(e,r){return this.stateManager.setNodeState(e,r),this}},{key:"setEdgeState",value:function(e,r){return this.stateManager.setEdgeState(e,r),this}},{key:"setGraphState",value:function(e){return this.stateManager.setGraphState(e),this}},{key:"_setPanning",value:function(e){this.stateManager.setGraphState({isPanning:e})}},{key:"_setZooming",value:function(e){this.stateManager.setGraphState({isZooming:e})}},{key:"_hasNodeDrag",value:function(){var e=this.internals.dragManager;return!!(e.pendingNode||e.session)}},{key:"_showGestureHint",value:function(e){var r=this.internals.settings;r.gestureTarget==="shared"&&(this.gestureHint=this.gestureHint||new td(this.container),this.gestureHint.show(e,r))}},{key:"setNodesState",value:function(e,r){return this.stateManager.setNodesState(e,r),this}},{key:"setEdgesState",value:function(e,r){return this.stateManager.setEdgesState(e,r),this}},{key:"updateContainerCursor",value:function(){var e=this.stateManager.hovered,r=this.resolvedStageStyle.cursor||"";this.container.style.cursor=e&&Bu(this.internals,e)||r}},{key:"installStyles",value:function(e,r){var i,o,s=this,l={nodes:(i=e?.nodes)!==null&&i!==void 0?i:xa.nodes,edges:(o=e?.edges)!==null&&o!==void 0?o:xa.edges,stage:e?.stage},u=Zr(l.nodes),d=Qr(l.edges),c=bn(l.nodes);this.nodeReducer&&(c.dependency="graph-state");var f=bn(l.edges);if(this.edgeReducer&&(f.dependency="graph-state"),r.enableNodeDrag){var h=c.xAttribute,v=c.yAttribute;if((!h||!v)&&!r.dragPositionToAttributes&&!r.setNodeDragPosition)throw new Error('Sigma: `enableNodeDrag` is true but position attribute names could not be inferred from styles. Either use attribute bindings for x/y in your node styles (e.g. `x: { attribute: "x" }`), or provide a `dragPositionToAttributes` or `setNodeDragPosition` setting.')}if(!(e!=null&&e.nodes)&&!hn.every(function(p){return s.depthLayers.includes(p)}))throw new Error("Sigma: depthLayers must include ".concat(hn.join(", ")," for the built-in node styles."));if(!(e!=null&&e.edges)&&!fn.every(function(p){return s.depthLayers.includes(p)}))throw new Error("Sigma: depthLayers must include ".concat(fn.join(", ")," for the built-in edge styles."));return this.stylesDeclaration=l,this.nodeStyle=u,this.edgeStyle=d,this.edgeStyleAnalysis=f,c}},{key:"refreshStageStyle",value:function(){var e=this.resolvedStageStyle.background;this.resolvedStageStyle=Jr(this.stylesDeclaration.stage,this.stateManager.graphState);var r=this.resolvedStageStyle.background;r!==e&&(this.container.style.backgroundColor=r??""),this.updateContainerCursor()}},{key:"getNodeDisplayedLabels",value:function(){return new Set(this.labelRenderer.displayedNodeLabels)}},{key:"getEdgeDisplayedLabels",value:function(){return new Set(this.labelRenderer.displayedEdgeLabels)}},{key:"getSettings",value:function(){return O({},this.internals.settings)}},{key:"getSetting",value:function(e){return this.internals.settings[e]}},{key:"getStyles",value:function(){return O({},this.stylesDeclaration)}},{key:"setStyles",value:function(e){return this.internals.nodeStyleAnalysis=this.installStyles(e,this.internals.settings),this.refreshStageStyle(),this.refresh(),this}},{key:"getPrimitives",value:function(){return O({},this.internals.primitives)}},{key:"setSetting",value:function(e,r){return this.internals.settings[e]=r,An(this.internals.settings),this.handleSettingsUpdate(),this.scheduleRefresh(),this}},{key:"updateSetting",value:function(e,r){return this.setSetting(e,r(this.internals.settings[e])),this}},{key:"setSettings",value:function(e){return this.internals.settings=O(O({},this.internals.settings),e),An(this.internals.settings),this.handleSettingsUpdate(),this.scheduleRefresh(),this}},{key:"resize",value:function(e){var r=this.width,i=this.height;if(this.width=this.container.offsetWidth,this.height=this.container.offsetHeight,this.internals.pixelRatio=kt(),this.width===0)if(this.internals.settings.allowInvalidContainer)this.width=1;else throw new Error("Sigma: Container has no width. You can set the allowInvalidContainer setting to true to stop seeing this error.");if(this.height===0)if(this.internals.settings.allowInvalidContainer)this.height=1;else throw new Error("Sigma: Container has no height. You can set the allowInvalidContainer setting to true to stop seeing this error.");if(!e&&r===this.width&&i===this.height)return this;this.labelRenderer.labelsDirty=!0,this.pendingProcess==="none"&&(this.pendingProcess="nodes");for(var o=0,s=[this.mouseLayer].concat(V(Object.values(this.extraElements)));o<s.length;o++){var l=s[o];l.style.width=this.width+"px",l.style.height=this.height+"px"}return this.webGLContext&&(this.stageCanvas.setAttribute("width",this.width*this.internals.pixelRatio+"px"),this.stageCanvas.setAttribute("height",this.height*this.internals.pixelRatio+"px"),this.webGLContext.viewport(0,0,this.width*this.internals.pixelRatio,this.height*this.internals.pixelRatio)),this.emit("resize"),this}},{key:"clear",value:function(){return this.emit("beforeClear"),this.webGLContext.bindFramebuffer(WebGLRenderingContext.FRAMEBUFFER,null),this.webGLContext.clear(WebGLRenderingContext.COLOR_BUFFER_BIT),this.emit("afterClear"),this}},{key:"scheduleStateRefresh",value:function(){this.needToRefreshState=!0,this.scheduleRender()}},{key:"refreshState",value:function(){var e=this;this.stateManager.flushGraphStateFlags();var r=this.stateManager.graphStateChanged&&this.internals.nodeStyleAnalysis.dependency==="graph-state",i=this.stateManager.graphStateChanged&&this.edgeStyleAnalysis.dependency==="graph-state",o=!1;if(r)this.internals.graph.forEachNode(function(h){e.refreshNodeState(h)&&(o=!0)});else if(this.internals.nodeStyleAnalysis.dependency!=="static"){var s=M(this.stateManager.dirtyNodes),l;try{for(s.s();!(l=s.n()).done;){var u=l.value;this.refreshNodeState(u)&&(o=!0)}}catch(h){s.e(h)}finally{s.f()}}if(i)this.internals.graph.forEachEdge(function(h){e.refreshEdgeState(h)&&(o=!0)});else if(this.edgeStyleAnalysis.dependency!=="static"){var d=M(this.stateManager.dirtyEdges),c;try{for(d.s();!(c=d.n()).done;){var f=c.value;this.refreshEdgeState(f)&&(o=!0)}}catch(h){d.e(h)}finally{d.f()}}this.stateManager.graphStateChanged&&this.stylesDeclaration.stage&&this.refreshStageStyle(),this.stateManager.clearDirtyTracking(),o&&(this.pendingProcess="full")}},{key:"refreshNodeState",value:function(e){var r=this.internals.nodeDataCache[e];if(!r||this.nodeReducer){var i,o,s,l,u=(i=this.internals.nodeDataCache[e])===null||i===void 0?void 0:i.depth,d=(o=this.internals.nodeDataCache[e])===null||o===void 0?void 0:o.zIndex,c=(s=this.internals.nodeDataCache[e])===null||s===void 0?void 0:s.labelAttachment;this.updateNode(e);var f=this.internals.nodeDataCache[e];this.internals.attachmentManager&&f.labelAttachment!==c&&this.internals.attachmentManager.invalidateNode(e);var h;this.internals.nodeShapeMap&&this.internals.nodeGlobalShapeIds&&f.shape&&f.shape in this.internals.nodeShapeMap?h=this.internals.nodeGlobalShapeIds[this.internals.nodeShapeMap[f.shape]]:h=vt(f.shape||"circle"),bt((l=this.internals.nodeDataTexture).updateNode,l,[e,f.x,f.y,f.size,h].concat(V(Tn(f)),[f.color])),u&&f.depth!==u&&this.updateNodeDepthRanges(e,u,f.depth);var v=this.nodeProgramIndex[e];return v!==void 0&&(this.addNodeToProgram(e,v),this.nodeProgram.invalidateBuffers()),d!==void 0&&f.zIndex!==d}var p=this.internals.graph.getNodeAttributes(e),m=this.stateManager.peekNodeState(e),g=r.size,b=r.shape,y=r.depth,_=r.zIndex,x=r.labelAttachment,T=r.rotationAlignment,R=r.labelRotationAlignment,E=r.color;this.nodeStyle(p,m,this.stateManager.graphState,this.internals.graph,r),this.postEvaluateNode(r,p,m);var C=this.nodeGraphCoords[e],D=r.x!==C.x||r.y!==C.y;if(D&&(C.x=r.x,C.y=r.y),this.normalizationFunction.applyTo(r),this.internals.nodeShapeMap?(!r.shape||!(r.shape in this.internals.nodeShapeMap))&&(r.shape=Object.keys(this.internals.nodeShapeMap)[0]):this.nodeShapeSlug&&(r.shape=this.nodeShapeSlug),this.internals.attachmentManager&&r.labelAttachment!==x&&this.internals.attachmentManager.invalidateNode(e),et(this.internals.nodesWithForcedLabels,e,We(r)),et(this.internals.nodesWithBackdrop,e,Ea(r)),D||r.size!==g||r.shape!==b||r.rotationAlignment!==T||r.labelRotationAlignment!==R||r.color!==E){var P,w;this.internals.nodeShapeMap&&this.internals.nodeGlobalShapeIds&&r.shape&&r.shape in this.internals.nodeShapeMap?w=this.internals.nodeGlobalShapeIds[this.internals.nodeShapeMap[r.shape]]:w=vt(r.shape||"circle"),bt((P=this.internals.nodeDataTexture).updateNode,P,[e,r.x,r.y,r.size,w].concat(V(Tn(r)),[r.color]))}this.nodeBuckets.set(e,r.depth),r.depth!==y&&this.updateNodeDepthRanges(e,y,r.depth);var F=this.nodeProgramIndex[e];return F!==void 0&&(this.addNodeToProgram(e,F),this.nodeProgram.invalidateBuffers()),r.zIndex!==_}},{key:"refreshEdgeState",value:function(e){var r,i=this.internals.edgeDataTexture,o=i.getIndex(e),s=this.internals.edgeData[o];if(!s||this.edgeReducer){var l,u=s?.depth,d=s?.zIndex;this.updateEdge(e);var c=i.getIndex(e),f=this.internals.edgeData[c];u&&f.depth!==u&&this.updateEdgeDepthRanges(c,u,f.depth);var h=(l=this.edgePositions[c])!==null&&l!==void 0?l:-1;return h>=0&&(this.addEdgeToProgram(c,h,Xe(this.pickingState,"edge",e)),this.edgeProgram.invalidateBuffers()),d!==void 0&&f.zIndex!==d}var v=this.internals.graph.getEdgeAttributes(e),p=this.stateManager.peekEdgeState(e),m=s.depth,g=s.zIndex,b=s.size,y=s.path,_=s.selfLoopPath,x=s.parallelPath,T=s.head,R=s.tail;this.edgeStyle(v,p,this.stateManager.graphState,this.internals.graph,s),this.postEvaluateEdge(s,v),this.applyEdgeSpread(e,s,p),et(this.internals.edgesWithForcedLabels,e,We(s)),this.edgeDepths[o]=this.getDepthLayerIndex(s.depth),this.edgeIsParallel[o]=p.parallelCount>1,s.depth!==m&&this.updateEdgeDepthRanges(o,m,s.depth);var E=(r=this.edgePositions[o])!==null&&r!==void 0?r:-1;if(E>=0){var C=s.size!==b||s.path!==y||s.selfLoopPath!==_||s.parallelPath!==x||s.head!==T||s.tail!==R,D=Xe(this.pickingState,"edge",e);C?(this.addEdgeToProgram(o,E,D),this.edgeProgram.invalidateBuffers()):(this.edgeProgram.process(D,E,this.nodeDataByRow[i.getSourceIndex(o)],this.nodeDataByRow[i.getTargetIndex(o)],s,o),this.edgeProgram.invalidateBuffers())}return s.zIndex!==g}},{key:"refresh",value:function(e){var r=this,i=e?.skipIndexation!==void 0?e?.skipIndexation:!1,o=e?.schedule!==void 0?e.schedule:!1,s=!e||!e.partialGraph;if(s)this.clearEdgeIndices(),this.clearNodeIndices(),this.internals.graph.forEachNode(function(C,D){return r.addNode(C,D)}),this.addAllEdges(),this.pendingProcess="full";else{for(var l,u,d=((l=e.partialGraph)===null||l===void 0?void 0:l.nodes)||[],c=0,f=d?.length||0;c<f;c++){var h,v,p=""+d[c],m=(h=this.internals.nodeDataCache[p])===null||h===void 0?void 0:h.labelAttachment;if(this.updateNode(p),this.internals.attachmentManager&&((v=this.internals.nodeDataCache[p])!==null&&v!==void 0&&v.labelAttachment||m)&&this.internals.attachmentManager.invalidateNode(p),i){var g=this.nodeProgramIndex[p];if(g===void 0)throw new Error('Sigma: node "'.concat(p,`" can't be repaint`));this.addNodeToProgram(p,g)}}i&&d.length>0&&(this.nodeProgram.invalidateBuffers(),this.labelRenderer.labelsDirty=!0);for(var b=(e==null||(u=e.partialGraph)===null||u===void 0?void 0:u.edges)||[],y=0,_=b.length;y<_;y++){var x=""+b[y];if(this.updateEdge(x),i){var T,R=this.internals.edgeDataTexture.getIndex(x),E=(T=this.edgePositions[R])!==null&&T!==void 0?T:-1;if(E<0)throw new Error('Sigma: edge "'.concat(x,`" can't be repaint`));this.addEdgeToProgram(R,E,Xe(this.pickingState,"edge",x))}}i&&b.length>0&&(this.edgeProgram.invalidateBuffers(),this.labelRenderer.labelsDirty=!0),!i&&this.pendingProcess!=="full"&&(this.pendingProcess=b.length>0?"full":"nodes")}return o?this.scheduleRender():this.render(),this}},{key:"scheduleRender",value:function(){var e=this;return this.renderFrame||(this.renderFrame=requestAnimationFrame(function(){e.render()})),this}},{key:"scheduleRefresh",value:function(e){return this.refresh(O(O({},e),{},{schedule:!0}))}},{key:"getViewportZoomedState",value:function(e,r){var i=this.camera.getState(),o=i.ratio,s=i.angle,l=i.x,u=i.y,d=this.internals.settings,c=d.minCameraRatio,f=d.maxCameraRatio;typeof f=="number"&&(r=Math.min(r,f)),typeof c=="number"&&(r=Math.max(r,c));var h=r/o,v={x:this.width/2,y:this.height/2},p=this.viewportToFramedGraph(e),m=this.viewportToFramedGraph(v);return{angle:s,x:(p.x-m.x)*(1-h)+l,y:(p.y-m.y)*(1-h)+u,ratio:r}}},{key:"viewRectangle",value:function(){var e=this.viewportToFramedGraph({x:0,y:0}),r=this.viewportToFramedGraph({x:this.width,y:0}),i=this.viewportToFramedGraph({x:0,y:this.height});return{x1:e.x,y1:e.y,x2:r.x,y2:r.y,height:r.y-i.y}}},{key:"framedGraphToViewport",value:function(e){var r=arguments.length>1&&arguments[1]!==void 0?arguments[1]:{},i=!!r.cameraState||!!r.viewportDimensions||!!r.graphDimensions||!!r.padding,o=r.matrix||(i?Fe(r.cameraState||this.camera.getState(),r.viewportDimensions||this.getDimensions(),r.graphDimensions||this.getGraphDimensions(),r.padding||this.getStagePadding()):this.matrix),s=Ye(o,e);return{x:(1+s.x)*this.width/2,y:(1-s.y)*this.height/2}}},{key:"viewportToFramedGraph",value:function(e){var r=arguments.length>1&&arguments[1]!==void 0?arguments[1]:{},i=!!r.cameraState||!!r.viewportDimensions||!!r.graphDimensions||!!r.padding,o=r.matrix||(i?Fe(r.cameraState||this.camera.getState(),r.viewportDimensions||this.getDimensions(),r.graphDimensions||this.getGraphDimensions(),r.padding||this.getStagePadding(),!0):this.invMatrix),s=Ye(o,{x:e.x/this.width*2-1,y:1-e.y/this.height*2});return isNaN(s.x)&&(s.x=0),isNaN(s.y)&&(s.y=0),s}},{key:"viewportToGraph",value:function(e){var r=arguments.length>1&&arguments[1]!==void 0?arguments[1]:{};return this.normalizationFunction.inverse(this.viewportToFramedGraph(e,r))}},{key:"graphToViewport",value:function(e){var r=arguments.length>1&&arguments[1]!==void 0?arguments[1]:{};return this.framedGraphToViewport(this.normalizationFunction(e),r)}},{key:"graphToFramedGraph",value:function(e){return this.normalizationFunction(e)}},{key:"framedGraphToGraph",value:function(e){return this.normalizationFunction.inverse(e)}},{key:"getGraphToViewportRatio",value:function(){var e={x:0,y:0},r={x:1,y:1},i=Math.sqrt(Math.pow(e.x-r.x,2)+Math.pow(e.y-r.y,2)),o=this.graphToViewport(e),s=this.graphToViewport(r),l=Math.sqrt(Math.pow(o.x-s.x,2)+Math.pow(o.y-s.y,2));return l/i}},{key:"computeNodeExtent",value:function(){var e=this.nodeGraphCoords,r=Object.keys(e);if(!r.length)return{x:[0,1],y:[0,1]};for(var i=1/0,o=-1/0,s=1/0,l=-1/0,u=0,d=r.length;u<d;u++){var c=e[r[u]],f=c.x,h=c.y;f<i&&(i=f),f>o&&(o=f),h<s&&(s=h),h>l&&(l=h)}return{x:[i,o],y:[s,l]}}},{key:"getBBox",value:function(){return this.nodeExtent}},{key:"getCustomBBox",value:function(){return this.customBBox}},{key:"setCustomBBox",value:function(e){return this.customBBox=e,this.scheduleRender(),this}},{key:"kill",value:function(){var e,r,i,o,s;this.emit("kill"),this.removeAllListeners(),this.camera.cancelAnimation(),this.unbindCameraHandlers(),window.removeEventListener("resize",this.activeListeners.handleResize),this.mouseCaptor.kill(),this.touchCaptor.kill(),this.internals.hoverResolver.kill(),this.unbindGraphHandlers(),this.clearIndices(),this.clearState(),this.internals.nodeDataCache={},this.internals.edgeData=[],this.renderFrame&&(cancelAnimationFrame(this.renderFrame),this.renderFrame=null);for(var l=this.container;l.firstChild;)l.removeChild(l.firstChild);this.nodeProgram.kill(),this.nodeFramePass.kill(),this.edgeProgram.kill(),this.edgeFramePass.kill(),this.internals.labelProgram.kill(),(e=this.internals.edgeLabelProgram)===null||e===void 0||e.kill(),(r=this.internals.edgeLabelBackgroundProgram)===null||r===void 0||r.kill(),this.internals.backdropProgram.kill(),this.internals.labelBackgroundProgram.kill(),(i=this.internals.attachmentProgram)===null||i===void 0||i.kill(),(o=this.internals.attachmentManager)===null||o===void 0||o.kill(),this.internals.attachmentProgram=null,this.internals.attachmentManager=null;var u=M(this.customLayerPrograms.values()),d;try{for(u.s();!(d=u.n()).done;){var c=d.value.program;c.kill()}}catch(v){u.e(v)}finally{u.f()}if(this.customLayerPrograms.clear(),this.sdfAtlas&&(this.sdfAtlas=null),this.internals.nodeDataTexture&&(this.internals.nodeDataTexture.kill(),this.internals.nodeDataTexture=null),this.internals.nodeFrameTexture&&(this.internals.nodeFrameTexture.kill(),this.internals.nodeFrameTexture=null),this.internals.edgeDataTexture&&(this.internals.edgeDataTexture.kill(),this.internals.edgeDataTexture=null),this.internals.edgeFrameTexture&&(this.internals.edgeFrameTexture.kill(),this.internals.edgeFrameTexture=null),this.webGLContext){var f;(f=this.webGLContext.getExtension("WEBGL_lose_context"))===null||f===void 0||f.loseContext(),this.webGLContext=null}(s=this.gestureHint)===null||s===void 0||s.kill(),this.gestureHint=null,this.mouseLayer.remove();for(var h in this.extraElements)this.extraElements[h].remove();this.extraElements={}}},{key:"scaleSize",value:function(){var e=arguments.length>0&&arguments[0]!==void 0?arguments[0]:1,r=arguments.length>1&&arguments[1]!==void 0?arguments[1]:this.camera.ratio;return e/this.internals.settings.zoomToSizeRatioFunction(r)*(this.getSetting("itemSizesReference")==="positions"?r*this.graphToViewportRatio:1)}},{key:"getStageCanvas",value:function(){return this.stageCanvas}},{key:"getMouseLayer",value:function(){return this.mouseLayer}}])})(xn),cd=dd;var kh=Ce(Qe());function hd(n){var a=n??{},t=a.segments,e=t===void 0?16:t,r=`
// Compute control point from curvature
// Control point is placed perpendicular to the midpoint of source-target line
vec2 computeControlPoint(vec2 source, vec2 target, float curvature) {
  vec2 midpoint = 0.5 * (source + target);
  vec2 delta = target - source;
  // Perpendicular direction (rotated 90 degrees)
  vec2 perp = vec2(-delta.y, delta.x);
  float len = length(perp);
  if (len < 0.0001) return midpoint;
  perp = perp / len;
  // Offset by curvature * edge length
  return midpoint + perp * curvature * len;
}

// Position at parameter t \u2208 [0, 1]
vec2 path_curved_position(float t, vec2 source, vec2 target) {
  float curvature = v_curvature;
  vec2 control = computeControlPoint(source, target, curvature);
  float u = 1.0 - t;
  return u * u * source + 2.0 * u * t * control + t * t * target;
}

// Derivative of quadratic Bezier (for efficient arc length computation)
vec2 path_curved_derivative(float t, vec2 source, vec2 target) {
  float curvature = v_curvature;
  vec2 control = computeControlPoint(source, target, curvature);
  // B'(t) = 2(1-t)(P1-P0) + 2t(P2-P1)
  return 2.0 * (1.0 - t) * (control - source) + 2.0 * t * (target - control);
}

// Approximate arc length using 5-point Gauss-Legendre quadrature
float path_curved_length(vec2 source, vec2 target) {
  // Gauss-Legendre 5-point weights and abscissae
  const float x1 = 0.9061798459, x2 = 0.5384693101;
  const float w1 = 0.2369268850, w2 = 0.4786286705, w3 = 0.5688888889;

  // Transform from [-1,1] to [0,1]: t = 0.5 * (x + 1)
  float t1a = 0.5 * (-x1 + 1.0), t1b = 0.5 * (x1 + 1.0);
  float t2a = 0.5 * (-x2 + 1.0), t2b = 0.5 * (x2 + 1.0);

  // Evaluate derivative magnitudes at sample points
  float d1a = length(path_curved_derivative(t1a, source, target));
  float d1b = length(path_curved_derivative(t1b, source, target));
  float d2a = length(path_curved_derivative(t2a, source, target));
  float d2b = length(path_curved_derivative(t2b, source, target));
  float d3 = length(path_curved_derivative(0.5, source, target));

  // Sum weighted samples (factor of 0.5 for interval transformation)
  return 0.5 * (w1 * (d1a + d1b) + w2 * (d2a + d2b) + w3 * d3);
}
`;return{name:"curved",segments:e,glsl:r,uniforms:[],attributes:[{name:"curvature",size:1,type:WebGL2RenderingContext.FLOAT}],variables:{curvature:{type:"number",default:0}},spread:{variable:"curvature",compute:function(o,s,l){return(o-(s-1)/2)*l}}}}function fd(n){var a=n??{},t=a.lengthRatio,e=t===void 0?5:t,r=a.widthRatio,i=r===void 0?4:r,o=a.margin,s=o===void 0?0:o,l=`
// Arrow SDF: triangle with base at x=0, tip at x=lengthRatio
// uv.x: 0 (base) to lengthRatio (tip), uv.y: [-halfW, +halfW]
// Returns signed distance (negative inside, positive outside)
float extremity_arrow(vec2 uv, float lengthRatio, float widthRatio) {
  float x = uv.x;
  float y = abs(uv.y);
  float halfW = widthRatio * 0.5;

  // Past the tip: euclidean distance to tip point
  if (x > lengthRatio) {
    return length(vec2(x - lengthRatio, y));
  }

  // Back edge: signed distance to x=0 line
  float backDist = -x;

  // Side edge: signed distance to sloped triangle edge
  float clampedX = max(0.0, x);
  float maxY = halfW * (1.0 - clampedX / lengthRatio);
  float sideDist = y - maxY;

  // Convex shape SDF = max of half-plane distances
  return max(backDist, sideDist);
}
`;return{name:"arrow",glsl:l,length:e,widthFactor:i,margin:s,uniforms:[],attributes:[]}}var Gh=Ce(_n());var Bh=Ce(Qe());function jt(n,a){return{type:"number",default:n,variable:a?.variable}}function Xt(n,a){return{type:"color",default:n,variable:a?.variable}}function Oo(n,a){return{type:"boolean",default:n,variable:a?.variable}}function Bo(n,a){return{type:{enum:n},default:a,variable:!1}}function qn(n,a){return{type:"array",items:n,minItems:a?.minItems}}function Za(n,a){(a==null||a>n.length)&&(a=n.length);for(var t=0,e=Array(a);t<a;t++)e[t]=n[t];return e}function gd(n){if(Array.isArray(n))return Za(n)}function vd(n){if(typeof Symbol<"u"&&n[Symbol.iterator]!=null||n["@@iterator"]!=null)return Array.from(n)}function pd(n,a){if(n){if(typeof n=="string")return Za(n,a);var t={}.toString.call(n).slice(8,-1);return t==="Object"&&n.constructor&&(t=n.constructor.name),t==="Map"||t==="Set"?Array.from(n):t==="Arguments"||/^(?:Ui|I)nt(?:8|16|32)(?:Clamped)?Array$/.test(t)?Za(n,a):void 0}}function md(){throw new TypeError(`Invalid attempt to spread non-iterable instance.
In order to be iterable, non-array objects must have a [Symbol.iterator]() method.`)}function be(n){return gd(n)||vd(n)||pd(n)||md()}function Yt(n){"@babel/helpers - typeof";return Yt=typeof Symbol=="function"&&typeof Symbol.iterator=="symbol"?function(a){return typeof a}:function(a){return a&&typeof Symbol=="function"&&a.constructor===Symbol&&a!==Symbol.prototype?"symbol":typeof a},Yt(n)}var Vh={slices:qn({color:Xt("#000000",{variable:!0}),value:jt(1,{variable:!0})}),offset:jt(0,{variable:!0}),defaultColor:Xt("#000000")},Wo="#000000";var qt=2*Math.PI;function Uo(n){return typeof n=="string"}function Qa(n){return Yt(n)==="object"&&n!==null&&"attribute"in n}function Ja(n){return Yt(n)==="object"&&n!==null&&"attribute"in n}function Ho(n){return typeof n=="number"}function er(n){return Yt(n)==="object"&&n!==null&&"attribute"in n}function bd(n,a){var t=[].concat(be(er(a)?["float v_offset"]:[]),be(n.flatMap(function(f,h){var v=f.color;return Qa(v)?["vec4 v_sliceColor_".concat(h+1)]:[]})),be(n.flatMap(function(f,h){var v=f.value;return Ja(v)?["float v_sliceValue_".concat(h+1)]:[]}))),e=[].concat(be(Ho(a)?["float u_offset"]:[]),["vec4 u_defaultColor"],be(n.flatMap(function(f,h){var v=f.color;return Uo(v)?["vec4 u_sliceColor_".concat(h+1)]:[]}))),r=[].concat(be(t),be(e)).join(", "),i=n.map(function(f,h){var v=f.color;return Qa(v)?"  vec4 sliceColor_".concat(h+1," = v_sliceColor_").concat(h+1,";"):"  vec4 sliceColor_".concat(h+1," = u_sliceColor_").concat(h+1,";")}).join(`
`),o=n.map(function(f,h){return"  sliceColor_".concat(h+1,".a *= bias;")}).join(`
`),s=n.map(function(f,h){var v=f.value,p=Ja(v)?"v_sliceValue_".concat(h+1):J(typeof v=="number"?v:1);return"  float sliceValue_".concat(h+1," = ").concat(p,";")}).join(`
`),l=n.map(function(f,h){return"sliceValue_".concat(h+1)}).join(" + "),u=n.map(function(f,h){return"    float angle_".concat(h+1," = angle_").concat(h," + sliceValue_").concat(h+1," * ").concat(J(qt)," / total;")}).join(`
`),d=n.slice(1).map(function(f,h){return"  color = mix(color, sliceColor_".concat(h+2,", smoothstep(angle_").concat(h+1," - aa, angle_").concat(h+1," + aa, angle));")}).join(`
`),c=`
vec4 layer_piechart(`.concat(r,`) {
  const float bias = 255.0 / 254.0;
  float offsetValue = `).concat(er(a)?"v_offset":"u_offset",`;

  // Calculate angle from UV coordinates
  // atan2(y, x) gives angle in [-PI, PI], we convert to [0, 2*PI]
  // Note: Camera rotation is handled at the program level (vertex shader)
  float angle = atan(context.uv.y, context.uv.x);
  if (angle < 0.0) angle += `).concat(J(qt),`;

  // Apply offset
  angle = angle + offsetValue;
  angle = mod(angle, `).concat(J(qt),`);

  // Set up colors
`).concat(i,`
`).concat(o,`

  // Set up values
`).concat(s,`

  // Normalize slice values into boundary angles
  float total = `).concat(l,`;

  // Fall back to default color if all slices are zero
  if (total <= 0.0) {
    vec4 fallback = u_defaultColor;
    fallback.a *= bias;
    return fallback;
  }

  float angle_0 = 0.0;
`).concat(u,`

  // ~1px expressed in angle units at this radius (arc length = radius * angle)
  float r = length(context.uv);
  float aa = context.aaWidth / max(r, context.aaWidth);

  vec4 color = sliceColor_1;
`).concat(d,`

  // Blend the last/first boundary across the mod() seam at 0 / 2*PI
  color = mix(sliceColor_`).concat(n.length,`, color, smoothstep(-aa, aa, angle));
  color = mix(color, sliceColor_1, smoothstep(`).concat(J(qt)," - aa, ").concat(J(qt),` + aa, angle));

  return color;
}
`);return c}function yd(n){var a,t,e,r=(a=n?.slices)!==null&&a!==void 0?a:[],i=(t=n?.offset)!==null&&t!==void 0?t:0,o=(e=n?.defaultColor)!==null&&e!==void 0?e:Wo;if(r.length===0)return{name:"piechart",uniforms:[],attributes:[],glsl:"vec4 layer_piechart() { return vec4(0.0); }"};var s=WebGL2RenderingContext,l=s.UNSIGNED_BYTE,u=s.FLOAT,d=[].concat(be(Ho(i)?[{name:"u_offset",type:"float",value:i}]:[]),[{name:"u_defaultColor",type:"vec4",value:Be(o)}],be(r.flatMap(function(f,h){var v=f.color;return Uo(v)?[{name:"u_sliceColor_".concat(h+1),type:"vec4",value:Be(v)}]:[]}))),c=[].concat(be(er(i)?[{name:"offset",size:1,type:u,source:i.attribute,defaultValue:i.default}]:[]),be(r.flatMap(function(f,h){var v=f.color;return Qa(v)?[{name:"sliceColor_".concat(h+1),size:4,type:l,normalized:!0,source:v.attribute,defaultValue:v.default||Wo}]:[]})),be(r.flatMap(function(f,h){var v=f.value;return Ja(v)?[{name:"sliceValue_".concat(h+1),size:1,type:u,source:v.attribute,defaultValue:v.default}]:[]})));return{name:"piechart",uniforms:d,attributes:c,glsl:bd(r,i)}}function tr(n,a){(a==null||a>n.length)&&(a=n.length);for(var t=0,e=Array(a);t<a;t++)e[t]=n[t];return e}function xd(n){if(Array.isArray(n))return tr(n)}function _d(n){if(typeof Symbol<"u"&&n[Symbol.iterator]!=null||n["@@iterator"]!=null)return Array.from(n)}function Td(n,a){if(n){if(typeof n=="string")return tr(n,a);var t={}.toString.call(n).slice(8,-1);return t==="Object"&&n.constructor&&(t=n.constructor.name),t==="Map"||t==="Set"?Array.from(n):t==="Arguments"||/^(?:Ui|I)nt(?:8|16|32)(?:Clamped)?Array$/.test(t)?tr(n,a):void 0}}function Sd(){throw new TypeError(`Invalid attempt to spread non-iterable instance.
In order to be iterable, non-array objects must have a [Symbol.iterator]() method.`)}function St(n){return xd(n)||_d(n)||Td(n)||Sd()}function Kn(n){"@babel/helpers - typeof";return Kn=typeof Symbol=="function"&&typeof Symbol.iterator=="symbol"?function(a){return typeof a}:function(a){return a&&typeof Symbol=="function"&&a.constructor===Symbol&&a!==Symbol.prototype?"symbol":typeof a},Kn(n)}function nr(n){return Kn(n)==="object"&&n!==null&&"attribute"in n}function $o(n){return typeof n=="string"}function Yn(n){return Kn(n)==="object"&&n!==null&&"attribute"in n}function Ed(n){var a=n.filter(function(m){return m.fill}).length,t=J(a||1),e=n.flatMap(function(m,g){if(m.fill)return[];var b=m.size,y=m.mode,_=y==="pixels",x;return Yn(b)?x="v_borderSize_".concat(g+1):x=J(typeof b=="number"?b:0),_?["  float borderSize_".concat(g+1," = ").concat(x," * context.pixelToUV;")]:["  float borderSize_".concat(g+1," = context.shapeHalfSize * ").concat(x,";")]}).join(`
`),r=n.flatMap(function(m,g){return m.fill?[]:["borderSize_".concat(g+1)]}).join(" + "),i=r||"0.0",o=n.flatMap(function(m,g){return m.fill?["  float borderSize_".concat(g+1," = fillBorderSize;")]:[]}).join(`
`),s=n.map(function(m,g){return"  float boundary_".concat(g+1," = boundary_").concat(g," - borderSize_").concat(g+1,";")}).join(`
`),l=n.map(function(m,g){var b=m.color;return nr(b)?"  vec4 borderColor_".concat(g+1," = v_borderColor_").concat(g+1,";"):"  vec4 borderColor_".concat(g+1," = u_borderColor_").concat(g+1,";")}).join(`
`),u=n.map(function(m,g){return"  borderColor_".concat(g+1,`.a *= bias;
  if (borderSize_`).concat(g+1," <= 2.0 * context.aaWidth) { borderColor_").concat(g+1," = ").concat(g===0?"borderColor_1":"borderColor_".concat(g),"; }")}).join(`
`),d=n.map(function(m,g){return g===0?`if (context.sdf > boundary_1) {
    color = borderColor_1;
  } else `:"if (context.sdf > boundary_".concat(g,` - 2.0 * context.aaWidth) {
    color = mix(borderColor_`).concat(g+1,", borderColor_").concat(g,", (context.sdf - boundary_").concat(g,` + 2.0 * context.aaWidth) / (2.0 * context.aaWidth));
  } else if (context.sdf > boundary_`).concat(g+1,`) {
    color = borderColor_`).concat(g+1,`;
  } else `)}).join(""),c=[].concat(St(n.flatMap(function(m,g){var b=m.color;return nr(b)?["vec4 v_borderColor_".concat(g+1)]:[]})),St(n.flatMap(function(m,g){var b=m.size;return Yn(b)?["float v_borderSize_".concat(g+1)]:[]}))),f=n.flatMap(function(m,g){var b=m.color;return $o(b)?["vec4 u_borderColor_".concat(g+1)]:[]}),h=[].concat(St(c),St(f)).join(", "),v=Yn(n[0].size),p=`
vec4 layer_border(`.concat(h,`) {
  const float bias = 255.0 / 254.0;

  // Calculate border sizes (using context.shapeSize and context.pixelSize)
`).concat(e,`
`).concat(v?`
  // Early return if first border size is effectively zero (layer disabled)
  if (borderSize_1 <= context.aaWidth) {
    return vec4(0.0);
  }
`:"",`
  // Calculate fill border size (distribute remaining space)
  // Use inradiusFactor to get actual shape depth from the bounding size
  // For circle/square (inradiusFactor=1.0), this equals shapeSize
  // For triangle (inradiusFactor=0.5), this is half of shapeSize
  float shapeDepth = context.shapeSize * context.inradiusFactor;
  float fillBorderSize = (shapeDepth - (`).concat(i,")) / ").concat(t,`;
`).concat(o,`

  // Calculate cumulative boundaries (from outside to inside in SDF space)
  float boundary_0 = 0.0;  // Shape edge at context.sdf=0
`).concat(s,`

  // Set up colors
`).concat(l,`
`).concat(u,`

  // Select color based on SDF position with antialiasing
  // Note: outer edge AA (context.sdf > 0 transition) is handled by the composed generator's smoothstep
  vec4 color = vec4(0.0);
  `).concat(d,"{ color = borderColor_").concat(n.length,`; }

  return color;
}
`);return p}function Ad(n){var a,t=(a=n?.borders)!==null&&a!==void 0?a:[];if(t.length===0)return{name:"border",uniforms:[],attributes:[],glsl:"vec4 layer_border() { return vec4(0.0); }"};var e=WebGL2RenderingContext,r=e.UNSIGNED_BYTE,i=e.FLOAT,o=t.flatMap(function(l,u){var d=l.color;return $o(d)?[{name:"u_borderColor_".concat(u+1),type:"vec4",value:Be(d)}]:[]}),s=[].concat(St(t.flatMap(function(l,u){var d=l.color;return nr(d)?[{name:"borderColor_".concat(u+1),size:4,type:r,normalized:!0,source:d.attribute,defaultValue:d.default}]:[]})),St(t.flatMap(function(l,u){var d=l.size;return Yn(d)?[{name:"borderSize_".concat(u+1),size:1,type:i,source:d.attribute,defaultValue:d.default}]:[]})));return{name:"border",uniforms:o,attributes:s,glsl:Ed(t)}}var Kh={borders:qn({size:jt(.1,{variable:!0}),color:Xt("#000000",{variable:!0}),mode:Bo(["relative","pixels"],"relative"),fill:Oo(!1)})};var qo=Ce(Qe(),1);function Rd(){let n=arguments[0];for(let a=1,t=arguments.length;a<t;a++)if(arguments[a])for(let e in arguments[a])n[e]=arguments[a][e];return n}var oe=Rd;typeof Object.assign=="function"&&(oe=Object.assign);function xe(n,a,t,e){let r=n._nodes.get(a),i=null;return r&&(e==="mixed"?i=r.out&&r.out[t]||r.undirected&&r.undirected[t]:e==="directed"?i=r.out&&r.out[t]:i=r.undirected&&r.undirected[t]),i}function le(n){return typeof n=="object"&&n!==null}function Yo(n){let a;for(a in n)return!1;return!0}function ye(n,a,t){Object.defineProperty(n,a,{enumerable:!1,configurable:!1,writable:!0,value:t})}function Te(n,a,t){let e={enumerable:!0,configurable:!0};typeof t=="function"?e.get=t:(e.value=t,e.writable=!1),Object.defineProperty(n,a,e)}function Vo(n){return!(!le(n)||n.attributes&&!Array.isArray(n.attributes))}function Dd(){let n=Math.floor(Math.random()*256)&255;return()=>n++}function Ne(){let n=arguments,a=null,t=-1;return{[Symbol.iterator](){return this},next(){let e=null;do{if(a===null){if(t++,t>=n.length)return{done:!0};a=n[t][Symbol.iterator]()}if(e=a.next(),e.done){a=null;continue}break}while(!0);return e}}}function At(){return{[Symbol.iterator](){return this},next(){return{done:!0}}}}var Qt=class extends Error{constructor(a){super(),this.name="GraphError",this.message=a}},W=class n extends Qt{constructor(a){super(a),this.name="InvalidArgumentsGraphError",typeof Error.captureStackTrace=="function"&&Error.captureStackTrace(this,n.prototype.constructor)}},B=class n extends Qt{constructor(a){super(a),this.name="NotFoundGraphError",typeof Error.captureStackTrace=="function"&&Error.captureStackTrace(this,n.prototype.constructor)}},j=class n extends Qt{constructor(a){super(a),this.name="UsageGraphError",typeof Error.captureStackTrace=="function"&&Error.captureStackTrace(this,n.prototype.constructor)}};function Ko(n,a){this.key=n,this.attributes=a,this.clear()}Ko.prototype.clear=function(){this.inDegree=0,this.outDegree=0,this.undirectedDegree=0,this.undirectedLoops=0,this.directedLoops=0,this.in={},this.out={},this.undirected={}};function Zo(n,a){this.key=n,this.attributes=a,this.clear()}Zo.prototype.clear=function(){this.inDegree=0,this.outDegree=0,this.directedLoops=0,this.in={},this.out={}};function Qo(n,a){this.key=n,this.attributes=a,this.clear()}Qo.prototype.clear=function(){this.undirectedDegree=0,this.undirectedLoops=0,this.undirected={}};function Rt(n,a,t,e,r){this.key=a,this.attributes=r,this.undirected=n,this.source=t,this.target=e}Rt.prototype.attach=function(){let n="out",a="in";this.undirected&&(n=a="undirected");let t=this.source.key,e=this.target.key;this.source[n][e]=this,!(this.undirected&&t===e)&&(this.target[a][t]=this)};Rt.prototype.attachMulti=function(){let n="out",a="in",t=this.source.key,e=this.target.key;this.undirected&&(n=a="undirected");let r=this.source[n],i=r[e];if(typeof i>"u"){r[e]=this,this.undirected&&t===e||(this.target[a][t]=this);return}i.previous=this,this.next=i,r[e]=this,this.target[a][t]=this};Rt.prototype.detach=function(){let n=this.source.key,a=this.target.key,t="out",e="in";this.undirected&&(t=e="undirected"),delete this.source[t][a],delete this.target[e][n]};Rt.prototype.detachMulti=function(){let n=this.source.key,a=this.target.key,t="out",e="in";this.undirected&&(t=e="undirected"),this.previous===void 0?this.next===void 0?(delete this.source[t][a],delete this.target[e][n]):(this.next.previous=void 0,this.source[t][a]=this.next,this.target[e][n]=this.next):(this.previous.next=this.next,this.next!==void 0&&(this.next.previous=this.previous))};var Jo=0,es=1,wd=2,ts=3;function ze(n,a,t,e,r,i,o){let s,l,u,d;if(e=""+e,t===Jo){if(s=n._nodes.get(e),!s)throw new B(`Graph.${a}: could not find the "${e}" node in the graph.`);u=r,d=i}else if(t===ts){if(r=""+r,l=n._edges.get(r),!l)throw new B(`Graph.${a}: could not find the "${r}" edge in the graph.`);let c=l.source.key,f=l.target.key;if(e===c)s=l.target;else if(e===f)s=l.source;else throw new B(`Graph.${a}: the "${e}" node is not attached to the "${r}" edge (${c}, ${f}).`);u=i,d=o}else{if(l=n._edges.get(e),!l)throw new B(`Graph.${a}: could not find the "${e}" edge in the graph.`);t===es?s=l.source:s=l.target,u=r,d=i}return[s,u,d]}function Ld(n,a,t){n.prototype[a]=function(e,r,i){let[o,s]=ze(this,a,t,e,r,i);return o.attributes[s]}}function Cd(n,a,t){n.prototype[a]=function(e,r){let[i]=ze(this,a,t,e,r);return i.attributes}}function Pd(n,a,t){n.prototype[a]=function(e,r,i){let[o,s]=ze(this,a,t,e,r,i);return o.attributes.hasOwnProperty(s)}}function Fd(n,a,t){n.prototype[a]=function(e,r,i,o){let[s,l,u]=ze(this,a,t,e,r,i,o);return s.attributes[l]=u,this.emit("nodeAttributesUpdated",{key:s.key,type:"set",attributes:s.attributes,name:l}),this}}function kd(n,a,t){n.prototype[a]=function(e,r,i,o){let[s,l,u]=ze(this,a,t,e,r,i,o);if(typeof u!="function")throw new W(`Graph.${a}: updater should be a function.`);let d=s.attributes,c=u(d[l]);return d[l]=c,this.emit("nodeAttributesUpdated",{key:s.key,type:"set",attributes:s.attributes,name:l}),this}}function Id(n,a,t){n.prototype[a]=function(e,r,i){let[o,s]=ze(this,a,t,e,r,i);return delete o.attributes[s],this.emit("nodeAttributesUpdated",{key:o.key,type:"remove",attributes:o.attributes,name:s}),this}}function Nd(n,a,t){n.prototype[a]=function(e,r,i){let[o,s]=ze(this,a,t,e,r,i);if(!le(s))throw new W(`Graph.${a}: provided attributes are not a plain object.`);return o.attributes=s,this.emit("nodeAttributesUpdated",{key:o.key,type:"replace",attributes:o.attributes}),this}}function zd(n,a,t){n.prototype[a]=function(e,r,i){let[o,s]=ze(this,a,t,e,r,i);if(!le(s))throw new W(`Graph.${a}: provided attributes are not a plain object.`);return oe(o.attributes,s),this.emit("nodeAttributesUpdated",{key:o.key,type:"merge",attributes:o.attributes,data:s}),this}}function Gd(n,a,t){n.prototype[a]=function(e,r,i){let[o,s]=ze(this,a,t,e,r,i);if(typeof s!="function")throw new W(`Graph.${a}: provided updater is not a function.`);return o.attributes=s(o.attributes),this.emit("nodeAttributesUpdated",{key:o.key,type:"update",attributes:o.attributes}),this}}var Md=[{name:n=>`get${n}Attribute`,attacher:Ld},{name:n=>`get${n}Attributes`,attacher:Cd},{name:n=>`has${n}Attribute`,attacher:Pd},{name:n=>`set${n}Attribute`,attacher:Fd},{name:n=>`update${n}Attribute`,attacher:kd},{name:n=>`remove${n}Attribute`,attacher:Id},{name:n=>`replace${n}Attributes`,attacher:Nd},{name:n=>`merge${n}Attributes`,attacher:zd},{name:n=>`update${n}Attributes`,attacher:Gd}];function Od(n){Md.forEach(function({name:a,attacher:t}){t(n,a("Node"),Jo),t(n,a("Source"),es),t(n,a("Target"),wd),t(n,a("Opposite"),ts)})}function Bd(n,a,t){n.prototype[a]=function(e,r){let i;if(this.type!=="mixed"&&t!=="mixed"&&t!==this.type)throw new j(`Graph.${a}: cannot find this type of edges in your ${this.type} graph.`);if(arguments.length>2){if(this.multi)throw new j(`Graph.${a}: cannot use a {source,target} combo when asking about an edge's attributes in a MultiGraph since we cannot infer the one you want information about.`);let o=""+e,s=""+r;if(r=arguments[2],i=xe(this,o,s,t),!i)throw new B(`Graph.${a}: could not find an edge for the given path ("${o}" - "${s}").`)}else{if(t!=="mixed")throw new j(`Graph.${a}: calling this method with only a key (vs. a source and target) does not make sense since an edge with this key could have the other type.`);if(e=""+e,i=this._edges.get(e),!i)throw new B(`Graph.${a}: could not find the "${e}" edge in the graph.`)}return i.attributes[r]}}function Wd(n,a,t){n.prototype[a]=function(e){let r;if(this.type!=="mixed"&&t!=="mixed"&&t!==this.type)throw new j(`Graph.${a}: cannot find this type of edges in your ${this.type} graph.`);if(arguments.length>1){if(this.multi)throw new j(`Graph.${a}: cannot use a {source,target} combo when asking about an edge's attributes in a MultiGraph since we cannot infer the one you want information about.`);let i=""+e,o=""+arguments[1];if(r=xe(this,i,o,t),!r)throw new B(`Graph.${a}: could not find an edge for the given path ("${i}" - "${o}").`)}else{if(t!=="mixed")throw new j(`Graph.${a}: calling this method with only a key (vs. a source and target) does not make sense since an edge with this key could have the other type.`);if(e=""+e,r=this._edges.get(e),!r)throw new B(`Graph.${a}: could not find the "${e}" edge in the graph.`)}return r.attributes}}function Ud(n,a,t){n.prototype[a]=function(e,r){let i;if(this.type!=="mixed"&&t!=="mixed"&&t!==this.type)throw new j(`Graph.${a}: cannot find this type of edges in your ${this.type} graph.`);if(arguments.length>2){if(this.multi)throw new j(`Graph.${a}: cannot use a {source,target} combo when asking about an edge's attributes in a MultiGraph since we cannot infer the one you want information about.`);let o=""+e,s=""+r;if(r=arguments[2],i=xe(this,o,s,t),!i)throw new B(`Graph.${a}: could not find an edge for the given path ("${o}" - "${s}").`)}else{if(t!=="mixed")throw new j(`Graph.${a}: calling this method with only a key (vs. a source and target) does not make sense since an edge with this key could have the other type.`);if(e=""+e,i=this._edges.get(e),!i)throw new B(`Graph.${a}: could not find the "${e}" edge in the graph.`)}return i.attributes.hasOwnProperty(r)}}function Hd(n,a,t){n.prototype[a]=function(e,r,i){let o;if(this.type!=="mixed"&&t!=="mixed"&&t!==this.type)throw new j(`Graph.${a}: cannot find this type of edges in your ${this.type} graph.`);if(arguments.length>3){if(this.multi)throw new j(`Graph.${a}: cannot use a {source,target} combo when asking about an edge's attributes in a MultiGraph since we cannot infer the one you want information about.`);let s=""+e,l=""+r;if(r=arguments[2],i=arguments[3],o=xe(this,s,l,t),!o)throw new B(`Graph.${a}: could not find an edge for the given path ("${s}" - "${l}").`)}else{if(t!=="mixed")throw new j(`Graph.${a}: calling this method with only a key (vs. a source and target) does not make sense since an edge with this key could have the other type.`);if(e=""+e,o=this._edges.get(e),!o)throw new B(`Graph.${a}: could not find the "${e}" edge in the graph.`)}return o.attributes[r]=i,this.emit("edgeAttributesUpdated",{key:o.key,type:"set",attributes:o.attributes,name:r}),this}}function $d(n,a,t){n.prototype[a]=function(e,r,i){let o;if(this.type!=="mixed"&&t!=="mixed"&&t!==this.type)throw new j(`Graph.${a}: cannot find this type of edges in your ${this.type} graph.`);if(arguments.length>3){if(this.multi)throw new j(`Graph.${a}: cannot use a {source,target} combo when asking about an edge's attributes in a MultiGraph since we cannot infer the one you want information about.`);let s=""+e,l=""+r;if(r=arguments[2],i=arguments[3],o=xe(this,s,l,t),!o)throw new B(`Graph.${a}: could not find an edge for the given path ("${s}" - "${l}").`)}else{if(t!=="mixed")throw new j(`Graph.${a}: calling this method with only a key (vs. a source and target) does not make sense since an edge with this key could have the other type.`);if(e=""+e,o=this._edges.get(e),!o)throw new B(`Graph.${a}: could not find the "${e}" edge in the graph.`)}if(typeof i!="function")throw new W(`Graph.${a}: updater should be a function.`);return o.attributes[r]=i(o.attributes[r]),this.emit("edgeAttributesUpdated",{key:o.key,type:"set",attributes:o.attributes,name:r}),this}}function Vd(n,a,t){n.prototype[a]=function(e,r){let i;if(this.type!=="mixed"&&t!=="mixed"&&t!==this.type)throw new j(`Graph.${a}: cannot find this type of edges in your ${this.type} graph.`);if(arguments.length>2){if(this.multi)throw new j(`Graph.${a}: cannot use a {source,target} combo when asking about an edge's attributes in a MultiGraph since we cannot infer the one you want information about.`);let o=""+e,s=""+r;if(r=arguments[2],i=xe(this,o,s,t),!i)throw new B(`Graph.${a}: could not find an edge for the given path ("${o}" - "${s}").`)}else{if(t!=="mixed")throw new j(`Graph.${a}: calling this method with only a key (vs. a source and target) does not make sense since an edge with this key could have the other type.`);if(e=""+e,i=this._edges.get(e),!i)throw new B(`Graph.${a}: could not find the "${e}" edge in the graph.`)}return delete i.attributes[r],this.emit("edgeAttributesUpdated",{key:i.key,type:"remove",attributes:i.attributes,name:r}),this}}function jd(n,a,t){n.prototype[a]=function(e,r){let i;if(this.type!=="mixed"&&t!=="mixed"&&t!==this.type)throw new j(`Graph.${a}: cannot find this type of edges in your ${this.type} graph.`);if(arguments.length>2){if(this.multi)throw new j(`Graph.${a}: cannot use a {source,target} combo when asking about an edge's attributes in a MultiGraph since we cannot infer the one you want information about.`);let o=""+e,s=""+r;if(r=arguments[2],i=xe(this,o,s,t),!i)throw new B(`Graph.${a}: could not find an edge for the given path ("${o}" - "${s}").`)}else{if(t!=="mixed")throw new j(`Graph.${a}: calling this method with only a key (vs. a source and target) does not make sense since an edge with this key could have the other type.`);if(e=""+e,i=this._edges.get(e),!i)throw new B(`Graph.${a}: could not find the "${e}" edge in the graph.`)}if(!le(r))throw new W(`Graph.${a}: provided attributes are not a plain object.`);return i.attributes=r,this.emit("edgeAttributesUpdated",{key:i.key,type:"replace",attributes:i.attributes}),this}}function Xd(n,a,t){n.prototype[a]=function(e,r){let i;if(this.type!=="mixed"&&t!=="mixed"&&t!==this.type)throw new j(`Graph.${a}: cannot find this type of edges in your ${this.type} graph.`);if(arguments.length>2){if(this.multi)throw new j(`Graph.${a}: cannot use a {source,target} combo when asking about an edge's attributes in a MultiGraph since we cannot infer the one you want information about.`);let o=""+e,s=""+r;if(r=arguments[2],i=xe(this,o,s,t),!i)throw new B(`Graph.${a}: could not find an edge for the given path ("${o}" - "${s}").`)}else{if(t!=="mixed")throw new j(`Graph.${a}: calling this method with only a key (vs. a source and target) does not make sense since an edge with this key could have the other type.`);if(e=""+e,i=this._edges.get(e),!i)throw new B(`Graph.${a}: could not find the "${e}" edge in the graph.`)}if(!le(r))throw new W(`Graph.${a}: provided attributes are not a plain object.`);return oe(i.attributes,r),this.emit("edgeAttributesUpdated",{key:i.key,type:"merge",attributes:i.attributes,data:r}),this}}function qd(n,a,t){n.prototype[a]=function(e,r){let i;if(this.type!=="mixed"&&t!=="mixed"&&t!==this.type)throw new j(`Graph.${a}: cannot find this type of edges in your ${this.type} graph.`);if(arguments.length>2){if(this.multi)throw new j(`Graph.${a}: cannot use a {source,target} combo when asking about an edge's attributes in a MultiGraph since we cannot infer the one you want information about.`);let o=""+e,s=""+r;if(r=arguments[2],i=xe(this,o,s,t),!i)throw new B(`Graph.${a}: could not find an edge for the given path ("${o}" - "${s}").`)}else{if(t!=="mixed")throw new j(`Graph.${a}: calling this method with only a key (vs. a source and target) does not make sense since an edge with this key could have the other type.`);if(e=""+e,i=this._edges.get(e),!i)throw new B(`Graph.${a}: could not find the "${e}" edge in the graph.`)}if(typeof r!="function")throw new W(`Graph.${a}: provided updater is not a function.`);return i.attributes=r(i.attributes),this.emit("edgeAttributesUpdated",{key:i.key,type:"update",attributes:i.attributes}),this}}var Yd=[{name:n=>`get${n}Attribute`,attacher:Bd},{name:n=>`get${n}Attributes`,attacher:Wd},{name:n=>`has${n}Attribute`,attacher:Ud},{name:n=>`set${n}Attribute`,attacher:Hd},{name:n=>`update${n}Attribute`,attacher:$d},{name:n=>`remove${n}Attribute`,attacher:Vd},{name:n=>`replace${n}Attributes`,attacher:jd},{name:n=>`merge${n}Attributes`,attacher:Xd},{name:n=>`update${n}Attributes`,attacher:qd}];function Kd(n){Yd.forEach(function({name:a,attacher:t}){t(n,a("Edge"),"mixed"),t(n,a("DirectedEdge"),"directed"),t(n,a("UndirectedEdge"),"undirected")})}var Zd=[{name:"edges",type:"mixed"},{name:"inEdges",type:"directed",direction:"in"},{name:"outEdges",type:"directed",direction:"out"},{name:"inboundEdges",type:"mixed",direction:"in"},{name:"outboundEdges",type:"mixed",direction:"out"},{name:"directedEdges",type:"directed"},{name:"undirectedEdges",type:"undirected"}];function Qd(n,a,t,e){let r=!1;for(let i in a){if(i===e)continue;let o=a[i];if(r=t(o.key,o.attributes,o.source.key,o.target.key,o.source.attributes,o.target.attributes,o.undirected),n&&r)return o.key}}function Jd(n,a,t,e){let r,i,o,s=!1;for(let l in a)if(l!==e){r=a[l];do{if(i=r.source,o=r.target,s=t(r.key,r.attributes,i.key,o.key,i.attributes,o.attributes,r.undirected),n&&s)return r.key;r=r.next}while(r!==void 0)}}function ar(n,a){let t=Object.keys(n),e=t.length,r,i=0;return{[Symbol.iterator](){return this},next(){do if(r)r=r.next;else{if(i>=e)return{done:!0};let o=t[i++];if(o===a){r=void 0;continue}r=n[o]}while(!r);return{done:!1,value:{edge:r.key,attributes:r.attributes,source:r.source.key,target:r.target.key,sourceAttributes:r.source.attributes,targetAttributes:r.target.attributes,undirected:r.undirected}}}}}function ec(n,a,t,e){let r=a[t];if(!r)return;let i=r.source,o=r.target;if(e(r.key,r.attributes,i.key,o.key,i.attributes,o.attributes,r.undirected)&&n)return r.key}function tc(n,a,t,e){let r=a[t];if(!r)return;let i=!1;do{if(i=e(r.key,r.attributes,r.source.key,r.target.key,r.source.attributes,r.target.attributes,r.undirected),n&&i)return r.key;r=r.next}while(r!==void 0)}function rr(n,a){let t=n[a];if(t.next!==void 0)return{[Symbol.iterator](){return this},next(){if(!t)return{done:!0};let r={edge:t.key,attributes:t.attributes,source:t.source.key,target:t.target.key,sourceAttributes:t.source.attributes,targetAttributes:t.target.attributes,undirected:t.undirected};return t=t.next,{done:!1,value:r}}};let e=!1;return{[Symbol.iterator](){return this},next(){return e===!0?{done:!0}:(e=!0,{done:!1,value:{edge:t.key,attributes:t.attributes,source:t.source.key,target:t.target.key,sourceAttributes:t.source.attributes,targetAttributes:t.target.attributes,undirected:t.undirected}})}}}function nc(n,a){if(n.size===0)return[];if(a==="mixed"||a===n.type)return Array.from(n._edges.keys());let t=a==="undirected"?n.undirectedSize:n.directedSize,e=new Array(t),r=a==="undirected",i=n._edges.values(),o=0,s,l;for(;s=i.next(),s.done!==!0;)l=s.value,l.undirected===r&&(e[o++]=l.key);return e}function ns(n,a,t,e){if(a.size===0)return;let r=t!=="mixed"&&t!==a.type,i=t==="undirected",o,s,l=!1,u=a._edges.values();for(;o=u.next(),o.done!==!0;){if(s=o.value,r&&s.undirected!==i)continue;let{key:d,attributes:c,source:f,target:h}=s;if(l=e(d,c,f.key,h.key,f.attributes,h.attributes,s.undirected),n&&l)return d}}function ac(n,a){if(n.size===0)return At();let t=a!=="mixed"&&a!==n.type,e=a==="undirected",r=n._edges.values();return{[Symbol.iterator](){return this},next(){let i,o;for(;;){if(i=r.next(),i.done)return i;if(o=i.value,!(t&&o.undirected!==e))break}return{value:{edge:o.key,attributes:o.attributes,source:o.source.key,target:o.target.key,sourceAttributes:o.source.attributes,targetAttributes:o.target.attributes,undirected:o.undirected},done:!1}}}}function ir(n,a,t,e,r,i){let o=a?Jd:Qd,s;if(t!=="undirected"&&(e!=="out"&&(s=o(n,r.in,i),n&&s)||e!=="in"&&(s=o(n,r.out,i,e?void 0:r.key),n&&s))||t!=="directed"&&(s=o(n,r.undirected,i),n&&s))return s}function rc(n,a,t,e){let r=[];return ir(!1,n,a,t,e,function(i){r.push(i)}),r}function ic(n,a,t){let e=At();return n!=="undirected"&&(a!=="out"&&typeof t.in<"u"&&(e=Ne(e,ar(t.in))),a!=="in"&&typeof t.out<"u"&&(e=Ne(e,ar(t.out,a?void 0:t.key)))),n!=="directed"&&typeof t.undirected<"u"&&(e=Ne(e,ar(t.undirected))),e}function or(n,a,t,e,r,i,o){let s=t?tc:ec,l;if(a!=="undirected"&&(typeof r.in<"u"&&e!=="out"&&(l=s(n,r.in,i,o),n&&l)||typeof r.out<"u"&&e!=="in"&&(e||r.key!==i)&&(l=s(n,r.out,i,o),n&&l))||a!=="directed"&&typeof r.undirected<"u"&&(l=s(n,r.undirected,i,o),n&&l))return l}function oc(n,a,t,e,r){let i=[];return or(!1,n,a,t,e,r,function(o){i.push(o)}),i}function sc(n,a,t,e){let r=At();return n!=="undirected"&&(typeof t.in<"u"&&a!=="out"&&e in t.in&&(r=Ne(r,rr(t.in,e))),typeof t.out<"u"&&a!=="in"&&e in t.out&&(a||t.key!==e)&&(r=Ne(r,rr(t.out,e)))),n!=="directed"&&typeof t.undirected<"u"&&e in t.undirected&&(r=Ne(r,rr(t.undirected,e))),r}function lc(n,a){let{name:t,type:e,direction:r}=a;n.prototype[t]=function(i,o){if(e!=="mixed"&&this.type!=="mixed"&&e!==this.type)return[];if(!arguments.length)return nc(this,e);if(arguments.length===1){i=""+i;let s=this._nodes.get(i);if(typeof s>"u")throw new B(`Graph.${t}: could not find the "${i}" node in the graph.`);return rc(this.multi,e==="mixed"?this.type:e,r,s)}if(arguments.length===2){i=""+i,o=""+o;let s=this._nodes.get(i);if(!s)throw new B(`Graph.${t}:  could not find the "${i}" source node in the graph.`);if(!this._nodes.has(o))throw new B(`Graph.${t}:  could not find the "${o}" target node in the graph.`);return oc(e,this.multi,r,s,o)}throw new W(`Graph.${t}: too many arguments (expecting 0, 1 or 2 and got ${arguments.length}).`)}}function uc(n,a){let{name:t,type:e,direction:r}=a,i="forEach"+t[0].toUpperCase()+t.slice(1,-1);n.prototype[i]=function(u,d,c){if(!(e!=="mixed"&&this.type!=="mixed"&&e!==this.type)){if(arguments.length===1)return c=u,ns(!1,this,e,c);if(arguments.length===2){u=""+u,c=d;let f=this._nodes.get(u);if(typeof f>"u")throw new B(`Graph.${i}: could not find the "${u}" node in the graph.`);return ir(!1,this.multi,e==="mixed"?this.type:e,r,f,c)}if(arguments.length===3){u=""+u,d=""+d;let f=this._nodes.get(u);if(!f)throw new B(`Graph.${i}:  could not find the "${u}" source node in the graph.`);if(!this._nodes.has(d))throw new B(`Graph.${i}:  could not find the "${d}" target node in the graph.`);return or(!1,e,this.multi,r,f,d,c)}throw new W(`Graph.${i}: too many arguments (expecting 1, 2 or 3 and got ${arguments.length}).`)}};let o="map"+t[0].toUpperCase()+t.slice(1);n.prototype[o]=function(){let u=Array.prototype.slice.call(arguments),d=u.pop(),c;if(u.length===0){let f=0;e!=="directed"&&(f+=this.undirectedSize),e!=="undirected"&&(f+=this.directedSize),c=new Array(f);let h=0;u.push((v,p,m,g,b,y,_)=>{c[h++]=d(v,p,m,g,b,y,_)})}else c=[],u.push((f,h,v,p,m,g,b)=>{c.push(d(f,h,v,p,m,g,b))});return this[i].apply(this,u),c};let s="filter"+t[0].toUpperCase()+t.slice(1);n.prototype[s]=function(){let u=Array.prototype.slice.call(arguments),d=u.pop(),c=[];return u.push((f,h,v,p,m,g,b)=>{d(f,h,v,p,m,g,b)&&c.push(f)}),this[i].apply(this,u),c};let l="reduce"+t[0].toUpperCase()+t.slice(1);n.prototype[l]=function(){let u=Array.prototype.slice.call(arguments);if(u.length<2||u.length>4)throw new W(`Graph.${l}: invalid number of arguments (expecting 2, 3 or 4 and got ${u.length}).`);if(typeof u[u.length-1]=="function"&&typeof u[u.length-2]!="function")throw new W(`Graph.${l}: missing initial value. You must provide it because the callback takes more than one argument and we cannot infer the initial value from the first iteration, as you could with a simple array.`);let d,c;u.length===2?(d=u[0],c=u[1],u=[]):u.length===3?(d=u[1],c=u[2],u=[u[0]]):u.length===4&&(d=u[2],c=u[3],u=[u[0],u[1]]);let f=c;return u.push((h,v,p,m,g,b,y)=>{f=d(f,h,v,p,m,g,b,y)}),this[i].apply(this,u),f}}function dc(n,a){let{name:t,type:e,direction:r}=a,i="find"+t[0].toUpperCase()+t.slice(1,-1);n.prototype[i]=function(l,u,d){if(e!=="mixed"&&this.type!=="mixed"&&e!==this.type)return!1;if(arguments.length===1)return d=l,ns(!0,this,e,d);if(arguments.length===2){l=""+l,d=u;let c=this._nodes.get(l);if(typeof c>"u")throw new B(`Graph.${i}: could not find the "${l}" node in the graph.`);return ir(!0,this.multi,e==="mixed"?this.type:e,r,c,d)}if(arguments.length===3){l=""+l,u=""+u;let c=this._nodes.get(l);if(!c)throw new B(`Graph.${i}:  could not find the "${l}" source node in the graph.`);if(!this._nodes.has(u))throw new B(`Graph.${i}:  could not find the "${u}" target node in the graph.`);return or(!0,e,this.multi,r,c,u,d)}throw new W(`Graph.${i}: too many arguments (expecting 1, 2 or 3 and got ${arguments.length}).`)};let o="some"+t[0].toUpperCase()+t.slice(1,-1);n.prototype[o]=function(){let l=Array.prototype.slice.call(arguments),u=l.pop();return l.push((c,f,h,v,p,m,g)=>u(c,f,h,v,p,m,g)),!!this[i].apply(this,l)};let s="every"+t[0].toUpperCase()+t.slice(1,-1);n.prototype[s]=function(){let l=Array.prototype.slice.call(arguments),u=l.pop();return l.push((c,f,h,v,p,m,g)=>!u(c,f,h,v,p,m,g)),!this[i].apply(this,l)}}function cc(n,a){let{name:t,type:e,direction:r}=a,i=t.slice(0,-1)+"Entries";n.prototype[i]=function(o,s){if(e!=="mixed"&&this.type!=="mixed"&&e!==this.type)return At();if(!arguments.length)return ac(this,e);if(arguments.length===1){o=""+o;let l=this._nodes.get(o);if(!l)throw new B(`Graph.${i}: could not find the "${o}" node in the graph.`);return ic(e,r,l)}if(arguments.length===2){o=""+o,s=""+s;let l=this._nodes.get(o);if(!l)throw new B(`Graph.${i}:  could not find the "${o}" source node in the graph.`);if(!this._nodes.has(s))throw new B(`Graph.${i}:  could not find the "${s}" target node in the graph.`);return sc(e,r,l,s)}throw new W(`Graph.${i}: too many arguments (expecting 0, 1 or 2 and got ${arguments.length}).`)}}function hc(n){Zd.forEach(a=>{lc(n,a),uc(n,a),dc(n,a),cc(n,a)})}var fc=[{name:"neighbors",type:"mixed"},{name:"inNeighbors",type:"directed",direction:"in"},{name:"outNeighbors",type:"directed",direction:"out"},{name:"inboundNeighbors",type:"mixed",direction:"in"},{name:"outboundNeighbors",type:"mixed",direction:"out"},{name:"directedNeighbors",type:"directed"},{name:"undirectedNeighbors",type:"undirected"}];function na(){this.A=null,this.B=null}na.prototype.wrap=function(n){this.A===null?this.A=n:this.B===null&&(this.B=n)};na.prototype.has=function(n){return this.A!==null&&n in this.A||this.B!==null&&n in this.B};function Kt(n,a,t,e,r){for(let i in e){let o=e[i],s=o.source,l=o.target,u=s===t?l:s;if(a&&a.has(u.key))continue;let d=r(u.key,u.attributes);if(n&&d)return u.key}}function sr(n,a,t,e,r){if(a!=="mixed"){if(a==="undirected")return Kt(n,null,e,e.undirected,r);if(typeof t=="string")return Kt(n,null,e,e[t],r)}let i=new na,o;if(a!=="undirected"){if(t!=="out"){if(o=Kt(n,null,e,e.in,r),n&&o)return o;i.wrap(e.in)}if(t!=="in"){if(o=Kt(n,i,e,e.out,r),n&&o)return o;i.wrap(e.out)}}if(a!=="directed"&&(o=Kt(n,i,e,e.undirected,r),n&&o))return o}function gc(n,a,t){if(n!=="mixed"){if(n==="undirected")return Object.keys(t.undirected);if(typeof a=="string")return Object.keys(t[a])}let e=[];return sr(!1,n,a,t,function(r){e.push(r)}),e}function Zt(n,a,t){let e=Object.keys(t),r=e.length,i=0;return{[Symbol.iterator](){return this},next(){let o=null;do{if(i>=r)return n&&n.wrap(t),{done:!0};let s=t[e[i++]],l=s.source,u=s.target;if(o=l===a?u:l,n&&n.has(o.key)){o=null;continue}}while(o===null);return{done:!1,value:{neighbor:o.key,attributes:o.attributes}}}}}function vc(n,a,t){if(n!=="mixed"){if(n==="undirected")return Zt(null,t,t.undirected);if(typeof a=="string")return Zt(null,t,t[a])}let e=At(),r=new na;return n!=="undirected"&&(a!=="out"&&(e=Ne(e,Zt(r,t,t.in))),a!=="in"&&(e=Ne(e,Zt(r,t,t.out)))),n!=="directed"&&(e=Ne(e,Zt(r,t,t.undirected))),e}function pc(n,a){let{name:t,type:e,direction:r}=a;n.prototype[t]=function(i){if(e!=="mixed"&&this.type!=="mixed"&&e!==this.type)return[];i=""+i;let o=this._nodes.get(i);if(typeof o>"u")throw new B(`Graph.${t}: could not find the "${i}" node in the graph.`);return gc(e==="mixed"?this.type:e,r,o)}}function mc(n,a){let{name:t,type:e,direction:r}=a,i="forEach"+t[0].toUpperCase()+t.slice(1,-1);n.prototype[i]=function(u,d){if(e!=="mixed"&&this.type!=="mixed"&&e!==this.type)return;u=""+u;let c=this._nodes.get(u);if(typeof c>"u")throw new B(`Graph.${i}: could not find the "${u}" node in the graph.`);sr(!1,e==="mixed"?this.type:e,r,c,d)};let o="map"+t[0].toUpperCase()+t.slice(1);n.prototype[o]=function(u,d){let c=[];return this[i](u,(f,h)=>{c.push(d(f,h))}),c};let s="filter"+t[0].toUpperCase()+t.slice(1);n.prototype[s]=function(u,d){let c=[];return this[i](u,(f,h)=>{d(f,h)&&c.push(f)}),c};let l="reduce"+t[0].toUpperCase()+t.slice(1);n.prototype[l]=function(u,d,c){if(arguments.length<3)throw new W(`Graph.${l}: missing initial value. You must provide it because the callback takes more than one argument and we cannot infer the initial value from the first iteration, as you could with a simple array.`);let f=c;return this[i](u,(h,v)=>{f=d(f,h,v)}),f}}function bc(n,a){let{name:t,type:e,direction:r}=a,i=t[0].toUpperCase()+t.slice(1,-1),o="find"+i;n.prototype[o]=function(u,d){if(e!=="mixed"&&this.type!=="mixed"&&e!==this.type)return;u=""+u;let c=this._nodes.get(u);if(typeof c>"u")throw new B(`Graph.${o}: could not find the "${u}" node in the graph.`);return sr(!0,e==="mixed"?this.type:e,r,c,d)};let s="some"+i;n.prototype[s]=function(u,d){return!!this[o](u,d)};let l="every"+i;n.prototype[l]=function(u,d){return!this[o](u,(f,h)=>!d(f,h))}}function yc(n,a){let{name:t,type:e,direction:r}=a,i=t.slice(0,-1)+"Entries";n.prototype[i]=function(o){if(e!=="mixed"&&this.type!=="mixed"&&e!==this.type)return At();o=""+o;let s=this._nodes.get(o);if(typeof s>"u")throw new B(`Graph.${i}: could not find the "${o}" node in the graph.`);return vc(e==="mixed"?this.type:e,r,s)}}function xc(n){fc.forEach(a=>{pc(n,a),mc(n,a),bc(n,a),yc(n,a)})}function Zn(n,a,t,e,r){let i=e._nodes.values(),o=e.type,s,l,u,d,c,f,h;for(;s=i.next(),s.done!==!0;){let v=!1;if(l=s.value,o!=="undirected"){d=l.out;for(u in d){c=d[u];do{if(f=c.target,v=!0,h=r(l.key,f.key,l.attributes,f.attributes,c.key,c.attributes,c.undirected),n&&h)return c;c=c.next}while(c)}}if(o!=="directed"){d=l.undirected;for(u in d)if(!(a&&l.key>u)){c=d[u];do{if(f=c.target,f.key!==u&&(f=c.source),v=!0,h=r(l.key,f.key,l.attributes,f.attributes,c.key,c.attributes,c.undirected),n&&h)return c;c=c.next}while(c)}}if(t&&!v&&(h=r(l.key,null,l.attributes,null,null,null,null),n&&h))return null}}function _c(n,a){let t={key:n};return Yo(a.attributes)||(t.attributes=oe({},a.attributes)),t}function Tc(n,a,t){let e={key:a,source:t.source.key,target:t.target.key};return Yo(t.attributes)||(e.attributes=oe({},t.attributes)),n==="mixed"&&t.undirected&&(e.undirected=!0),e}function Sc(n){if(!le(n))throw new W('Graph.import: invalid serialized node. A serialized node should be a plain object with at least a "key" property.');if(!("key"in n))throw new W("Graph.import: serialized node is missing its key.");if("attributes"in n&&(!le(n.attributes)||n.attributes===null))throw new W("Graph.import: invalid attributes. Attributes should be a plain object, null or omitted.")}function Ec(n){if(!le(n))throw new W('Graph.import: invalid serialized edge. A serialized edge should be a plain object with at least a "source" & "target" property.');if(!("source"in n))throw new W("Graph.import: serialized edge is missing its source.");if(!("target"in n))throw new W("Graph.import: serialized edge is missing its target.");if("attributes"in n&&(!le(n.attributes)||n.attributes===null))throw new W("Graph.import: invalid attributes. Attributes should be a plain object, null or omitted.");if("undirected"in n&&typeof n.undirected!="boolean")throw new W("Graph.import: invalid undirectedness information. Undirected should be boolean or omitted.")}var Ac=Dd(),Rc=new Set(["directed","undirected","mixed"]),jo=new Set(["domain","_events","_eventsCount","_maxListeners"]),Dc=[{name:n=>`${n}Edge`,generateKey:!0},{name:n=>`${n}DirectedEdge`,generateKey:!0,type:"directed"},{name:n=>`${n}UndirectedEdge`,generateKey:!0,type:"undirected"},{name:n=>`${n}EdgeWithKey`},{name:n=>`${n}DirectedEdgeWithKey`,type:"directed"},{name:n=>`${n}UndirectedEdgeWithKey`,type:"undirected"}],wc={allowSelfLoops:!0,multi:!1,type:"mixed"};function Lc(n,a,t){if(t&&!le(t))throw new W(`Graph.addNode: invalid attributes. Expecting an object but got "${t}"`);if(a=""+a,t=t||{},n._nodes.has(a))throw new j(`Graph.addNode: the "${a}" node already exist in the graph.`);let e=new n.NodeDataClass(a,t);return n._nodes.set(a,e),n.emit("nodeAdded",{key:a,attributes:t}),e}function Xo(n,a,t){let e=new n.NodeDataClass(a,t);return n._nodes.set(a,e),n.emit("nodeAdded",{key:a,attributes:t}),e}function as(n,a,t,e,r,i,o,s){if(!e&&n.type==="undirected")throw new j(`Graph.${a}: you cannot add a directed edge to an undirected graph. Use the #.addEdge or #.addUndirectedEdge instead.`);if(e&&n.type==="directed")throw new j(`Graph.${a}: you cannot add an undirected edge to a directed graph. Use the #.addEdge or #.addDirectedEdge instead.`);if(s&&!le(s))throw new W(`Graph.${a}: invalid attributes. Expecting an object but got "${s}"`);if(i=""+i,o=""+o,s=s||{},!n.allowSelfLoops&&i===o)throw new j(`Graph.${a}: source & target are the same ("${i}"), thus creating a loop explicitly forbidden by this graph 'allowSelfLoops' option set to false.`);let l=n._nodes.get(i),u=n._nodes.get(o);if(!l)throw new B(`Graph.${a}: source node "${i}" not found.`);if(!u)throw new B(`Graph.${a}: target node "${o}" not found.`);let d={key:null,undirected:e,source:i,target:o,attributes:s};if(t)r=n._edgeKeyGenerator();else if(r=""+r,n._edges.has(r))throw new j(`Graph.${a}: the "${r}" edge already exists in the graph.`);if(!n.multi&&(e?typeof l.undirected[o]<"u":typeof l.out[o]<"u"))throw new j(`Graph.${a}: an edge linking "${i}" to "${o}" already exists. If you really want to add multiple edges linking those nodes, you should create a multi graph by using the 'multi' option.`);let c=new Rt(e,r,l,u,s);n._edges.set(r,c);let f=i===o;return e?(l.undirectedDegree++,u.undirectedDegree++,f&&(l.undirectedLoops++,n._undirectedSelfLoopCount++)):(l.outDegree++,u.inDegree++,f&&(l.directedLoops++,n._directedSelfLoopCount++)),n.multi?c.attachMulti():c.attach(),e?n._undirectedSize++:n._directedSize++,d.key=r,n.emit("edgeAdded",d),r}function Cc(n,a,t,e,r,i,o,s,l){if(!e&&n.type==="undirected")throw new j(`Graph.${a}: you cannot merge/update a directed edge to an undirected graph. Use the #.mergeEdge/#.updateEdge or #.addUndirectedEdge instead.`);if(e&&n.type==="directed")throw new j(`Graph.${a}: you cannot merge/update an undirected edge to a directed graph. Use the #.mergeEdge/#.updateEdge or #.addDirectedEdge instead.`);if(s){if(l){if(typeof s!="function")throw new W(`Graph.${a}: invalid updater function. Expecting a function but got "${s}"`)}else if(!le(s))throw new W(`Graph.${a}: invalid attributes. Expecting an object but got "${s}"`)}i=""+i,o=""+o;let u;if(l&&(u=s,s=void 0),!n.allowSelfLoops&&i===o)throw new j(`Graph.${a}: source & target are the same ("${i}"), thus creating a loop explicitly forbidden by this graph 'allowSelfLoops' option set to false.`);let d=n._nodes.get(i),c=n._nodes.get(o),f,h;if(!t&&(f=n._edges.get(r),f)){if((f.source.key!==i||f.target.key!==o)&&(!e||f.source.key!==o||f.target.key!==i))throw new j(`Graph.${a}: inconsistency detected when attempting to merge the "${r}" edge with "${i}" source & "${o}" target vs. ("${f.source.key}", "${f.target.key}").`);h=f}if(!h&&!n.multi&&d&&(h=e?d.undirected[o]:d.out[o]),h){let b=[h.key,!1,!1,!1];if(l?!u:!s)return b;if(l){let y=h.attributes;h.attributes=u(y),n.emit("edgeAttributesUpdated",{type:"replace",key:h.key,attributes:h.attributes})}else oe(h.attributes,s),n.emit("edgeAttributesUpdated",{type:"merge",key:h.key,attributes:h.attributes,data:s});return b}s=s||{},l&&u&&(s=u(s));let v={key:null,undirected:e,source:i,target:o,attributes:s};if(t)r=n._edgeKeyGenerator();else if(r=""+r,n._edges.has(r))throw new j(`Graph.${a}: the "${r}" edge already exists in the graph.`);let p=!1,m=!1;d||(d=Xo(n,i,{}),p=!0,i===o&&(c=d,m=!0)),c||(c=Xo(n,o,{}),m=!0),f=new Rt(e,r,d,c,s),n._edges.set(r,f);let g=i===o;return e?(d.undirectedDegree++,c.undirectedDegree++,g&&(d.undirectedLoops++,n._undirectedSelfLoopCount++)):(d.outDegree++,c.inDegree++,g&&(d.directedLoops++,n._directedSelfLoopCount++)),n.multi?f.attachMulti():f.attach(),e?n._undirectedSize++:n._directedSize++,v.key=r,n.emit("edgeAdded",v),[r,!0,p,m]}function Et(n,a){n._edges.delete(a.key);let{source:t,target:e,attributes:r}=a,i=a.undirected,o=t===e;i?(t.undirectedDegree--,e.undirectedDegree--,o&&(t.undirectedLoops--,n._undirectedSelfLoopCount--)):(t.outDegree--,e.inDegree--,o&&(t.directedLoops--,n._directedSelfLoopCount--)),n.multi?a.detachMulti():a.detach(),i?n._undirectedSize--:n._directedSize--,n.emit("edgeDropped",{key:a.key,attributes:r,source:t.key,target:e.key,undirected:i})}var te=class n extends qo.EventEmitter{constructor(a){if(super(),a=oe({},wc,a),typeof a.multi!="boolean")throw new W(`Graph.constructor: invalid 'multi' option. Expecting a boolean but got "${a.multi}".`);if(!Rc.has(a.type))throw new W(`Graph.constructor: invalid 'type' option. Should be one of "mixed", "directed" or "undirected" but got "${a.type}".`);if(typeof a.allowSelfLoops!="boolean")throw new W(`Graph.constructor: invalid 'allowSelfLoops' option. Expecting a boolean but got "${a.allowSelfLoops}".`);let t=a.type==="mixed"?Ko:a.type==="directed"?Zo:Qo;ye(this,"NodeDataClass",t);let e="geid_"+Ac()+"_",r=0,i=()=>{let o;do o=e+r++;while(this._edges.has(o));return o};ye(this,"_attributes",{}),ye(this,"_nodes",new Map),ye(this,"_edges",new Map),ye(this,"_directedSize",0),ye(this,"_undirectedSize",0),ye(this,"_directedSelfLoopCount",0),ye(this,"_undirectedSelfLoopCount",0),ye(this,"_edgeKeyGenerator",i),ye(this,"_options",a),jo.forEach(o=>ye(this,o,this[o])),Te(this,"order",()=>this._nodes.size),Te(this,"size",()=>this._edges.size),Te(this,"directedSize",()=>this._directedSize),Te(this,"undirectedSize",()=>this._undirectedSize),Te(this,"selfLoopCount",()=>this._directedSelfLoopCount+this._undirectedSelfLoopCount),Te(this,"directedSelfLoopCount",()=>this._directedSelfLoopCount),Te(this,"undirectedSelfLoopCount",()=>this._undirectedSelfLoopCount),Te(this,"multi",this._options.multi),Te(this,"type",this._options.type),Te(this,"allowSelfLoops",this._options.allowSelfLoops),Te(this,"implementation",()=>"graphology")}_resetInstanceCounters(){this._directedSize=0,this._undirectedSize=0,this._directedSelfLoopCount=0,this._undirectedSelfLoopCount=0}hasNode(a){return this._nodes.has(""+a)}hasDirectedEdge(a,t){if(this.type==="undirected")return!1;if(arguments.length===1){let e=""+a,r=this._edges.get(e);return!!r&&!r.undirected}else if(arguments.length===2){a=""+a,t=""+t;let e=this._nodes.get(a);return e?e.out.hasOwnProperty(t):!1}throw new W(`Graph.hasDirectedEdge: invalid arity (${arguments.length}, instead of 1 or 2). You can either ask for an edge id or for the existence of an edge between a source & a target.`)}hasUndirectedEdge(a,t){if(this.type==="directed")return!1;if(arguments.length===1){let e=""+a,r=this._edges.get(e);return!!r&&r.undirected}else if(arguments.length===2){a=""+a,t=""+t;let e=this._nodes.get(a);return e?e.undirected.hasOwnProperty(t):!1}throw new W(`Graph.hasDirectedEdge: invalid arity (${arguments.length}, instead of 1 or 2). You can either ask for an edge id or for the existence of an edge between a source & a target.`)}hasEdge(a,t){if(arguments.length===1){let e=""+a;return this._edges.has(e)}else if(arguments.length===2){a=""+a,t=""+t;let e=this._nodes.get(a);return e?typeof e.out<"u"&&e.out.hasOwnProperty(t)||typeof e.undirected<"u"&&e.undirected.hasOwnProperty(t):!1}throw new W(`Graph.hasEdge: invalid arity (${arguments.length}, instead of 1 or 2). You can either ask for an edge id or for the existence of an edge between a source & a target.`)}directedEdge(a,t){if(this.type==="undirected")return;if(a=""+a,t=""+t,this.multi)throw new j("Graph.directedEdge: this method is irrelevant with multigraphs since there might be multiple edges between source & target. See #.directedEdges instead.");let e=this._nodes.get(a);if(!e)throw new B(`Graph.directedEdge: could not find the "${a}" source node in the graph.`);if(!this._nodes.has(t))throw new B(`Graph.directedEdge: could not find the "${t}" target node in the graph.`);let r=e.out&&e.out[t]||void 0;if(r)return r.key}undirectedEdge(a,t){if(this.type==="directed")return;if(a=""+a,t=""+t,this.multi)throw new j("Graph.undirectedEdge: this method is irrelevant with multigraphs since there might be multiple edges between source & target. See #.undirectedEdges instead.");let e=this._nodes.get(a);if(!e)throw new B(`Graph.undirectedEdge: could not find the "${a}" source node in the graph.`);if(!this._nodes.has(t))throw new B(`Graph.undirectedEdge: could not find the "${t}" target node in the graph.`);let r=e.undirected&&e.undirected[t]||void 0;if(r)return r.key}edge(a,t){if(this.multi)throw new j("Graph.edge: this method is irrelevant with multigraphs since there might be multiple edges between source & target. See #.edges instead.");a=""+a,t=""+t;let e=this._nodes.get(a);if(!e)throw new B(`Graph.edge: could not find the "${a}" source node in the graph.`);if(!this._nodes.has(t))throw new B(`Graph.edge: could not find the "${t}" target node in the graph.`);let r=e.out&&e.out[t]||e.undirected&&e.undirected[t]||void 0;if(r)return r.key}areDirectedNeighbors(a,t){a=""+a,t=""+t;let e=this._nodes.get(a);if(!e)throw new B(`Graph.areDirectedNeighbors: could not find the "${a}" node in the graph.`);return this.type==="undirected"?!1:t in e.in||t in e.out}areOutNeighbors(a,t){a=""+a,t=""+t;let e=this._nodes.get(a);if(!e)throw new B(`Graph.areOutNeighbors: could not find the "${a}" node in the graph.`);return this.type==="undirected"?!1:t in e.out}areInNeighbors(a,t){a=""+a,t=""+t;let e=this._nodes.get(a);if(!e)throw new B(`Graph.areInNeighbors: could not find the "${a}" node in the graph.`);return this.type==="undirected"?!1:t in e.in}areUndirectedNeighbors(a,t){a=""+a,t=""+t;let e=this._nodes.get(a);if(!e)throw new B(`Graph.areUndirectedNeighbors: could not find the "${a}" node in the graph.`);return this.type==="directed"?!1:t in e.undirected}areNeighbors(a,t){a=""+a,t=""+t;let e=this._nodes.get(a);if(!e)throw new B(`Graph.areNeighbors: could not find the "${a}" node in the graph.`);return this.type!=="undirected"&&(t in e.in||t in e.out)||this.type!=="directed"&&t in e.undirected}areInboundNeighbors(a,t){a=""+a,t=""+t;let e=this._nodes.get(a);if(!e)throw new B(`Graph.areInboundNeighbors: could not find the "${a}" node in the graph.`);return this.type!=="undirected"&&t in e.in||this.type!=="directed"&&t in e.undirected}areOutboundNeighbors(a,t){a=""+a,t=""+t;let e=this._nodes.get(a);if(!e)throw new B(`Graph.areOutboundNeighbors: could not find the "${a}" node in the graph.`);return this.type!=="undirected"&&t in e.out||this.type!=="directed"&&t in e.undirected}inDegree(a){a=""+a;let t=this._nodes.get(a);if(!t)throw new B(`Graph.inDegree: could not find the "${a}" node in the graph.`);return this.type==="undirected"?0:t.inDegree}outDegree(a){a=""+a;let t=this._nodes.get(a);if(!t)throw new B(`Graph.outDegree: could not find the "${a}" node in the graph.`);return this.type==="undirected"?0:t.outDegree}directedDegree(a){a=""+a;let t=this._nodes.get(a);if(!t)throw new B(`Graph.directedDegree: could not find the "${a}" node in the graph.`);return this.type==="undirected"?0:t.inDegree+t.outDegree}undirectedDegree(a){a=""+a;let t=this._nodes.get(a);if(!t)throw new B(`Graph.undirectedDegree: could not find the "${a}" node in the graph.`);return this.type==="directed"?0:t.undirectedDegree}inboundDegree(a){a=""+a;let t=this._nodes.get(a);if(!t)throw new B(`Graph.inboundDegree: could not find the "${a}" node in the graph.`);let e=0;return this.type!=="directed"&&(e+=t.undirectedDegree),this.type!=="undirected"&&(e+=t.inDegree),e}outboundDegree(a){a=""+a;let t=this._nodes.get(a);if(!t)throw new B(`Graph.outboundDegree: could not find the "${a}" node in the graph.`);let e=0;return this.type!=="directed"&&(e+=t.undirectedDegree),this.type!=="undirected"&&(e+=t.outDegree),e}degree(a){a=""+a;let t=this._nodes.get(a);if(!t)throw new B(`Graph.degree: could not find the "${a}" node in the graph.`);let e=0;return this.type!=="directed"&&(e+=t.undirectedDegree),this.type!=="undirected"&&(e+=t.inDegree+t.outDegree),e}inDegreeWithoutSelfLoops(a){a=""+a;let t=this._nodes.get(a);if(!t)throw new B(`Graph.inDegreeWithoutSelfLoops: could not find the "${a}" node in the graph.`);return this.type==="undirected"?0:t.inDegree-t.directedLoops}outDegreeWithoutSelfLoops(a){a=""+a;let t=this._nodes.get(a);if(!t)throw new B(`Graph.outDegreeWithoutSelfLoops: could not find the "${a}" node in the graph.`);return this.type==="undirected"?0:t.outDegree-t.directedLoops}directedDegreeWithoutSelfLoops(a){a=""+a;let t=this._nodes.get(a);if(!t)throw new B(`Graph.directedDegreeWithoutSelfLoops: could not find the "${a}" node in the graph.`);return this.type==="undirected"?0:t.inDegree+t.outDegree-t.directedLoops*2}undirectedDegreeWithoutSelfLoops(a){a=""+a;let t=this._nodes.get(a);if(!t)throw new B(`Graph.undirectedDegreeWithoutSelfLoops: could not find the "${a}" node in the graph.`);return this.type==="directed"?0:t.undirectedDegree-t.undirectedLoops*2}inboundDegreeWithoutSelfLoops(a){a=""+a;let t=this._nodes.get(a);if(!t)throw new B(`Graph.inboundDegreeWithoutSelfLoops: could not find the "${a}" node in the graph.`);let e=0,r=0;return this.type!=="directed"&&(e+=t.undirectedDegree,r+=t.undirectedLoops*2),this.type!=="undirected"&&(e+=t.inDegree,r+=t.directedLoops),e-r}outboundDegreeWithoutSelfLoops(a){a=""+a;let t=this._nodes.get(a);if(!t)throw new B(`Graph.outboundDegreeWithoutSelfLoops: could not find the "${a}" node in the graph.`);let e=0,r=0;return this.type!=="directed"&&(e+=t.undirectedDegree,r+=t.undirectedLoops*2),this.type!=="undirected"&&(e+=t.outDegree,r+=t.directedLoops),e-r}degreeWithoutSelfLoops(a){a=""+a;let t=this._nodes.get(a);if(!t)throw new B(`Graph.degreeWithoutSelfLoops: could not find the "${a}" node in the graph.`);let e=0,r=0;return this.type!=="directed"&&(e+=t.undirectedDegree,r+=t.undirectedLoops*2),this.type!=="undirected"&&(e+=t.inDegree+t.outDegree,r+=t.directedLoops*2),e-r}source(a){a=""+a;let t=this._edges.get(a);if(!t)throw new B(`Graph.source: could not find the "${a}" edge in the graph.`);return t.source.key}target(a){a=""+a;let t=this._edges.get(a);if(!t)throw new B(`Graph.target: could not find the "${a}" edge in the graph.`);return t.target.key}extremities(a){a=""+a;let t=this._edges.get(a);if(!t)throw new B(`Graph.extremities: could not find the "${a}" edge in the graph.`);return[t.source.key,t.target.key]}opposite(a,t){a=""+a,t=""+t;let e=this._edges.get(t);if(!e)throw new B(`Graph.opposite: could not find the "${t}" edge in the graph.`);let r=e.source.key,i=e.target.key;if(a===r)return i;if(a===i)return r;throw new B(`Graph.opposite: the "${a}" node is not attached to the "${t}" edge (${r}, ${i}).`)}hasExtremity(a,t){a=""+a,t=""+t;let e=this._edges.get(a);if(!e)throw new B(`Graph.hasExtremity: could not find the "${a}" edge in the graph.`);return e.source.key===t||e.target.key===t}isUndirected(a){a=""+a;let t=this._edges.get(a);if(!t)throw new B(`Graph.isUndirected: could not find the "${a}" edge in the graph.`);return t.undirected}isDirected(a){a=""+a;let t=this._edges.get(a);if(!t)throw new B(`Graph.isDirected: could not find the "${a}" edge in the graph.`);return!t.undirected}isSelfLoop(a){a=""+a;let t=this._edges.get(a);if(!t)throw new B(`Graph.isSelfLoop: could not find the "${a}" edge in the graph.`);return t.source===t.target}addNode(a,t){return Lc(this,a,t).key}mergeNode(a,t){if(t&&!le(t))throw new W(`Graph.mergeNode: invalid attributes. Expecting an object but got "${t}"`);a=""+a,t=t||{};let e=this._nodes.get(a);return e?(t&&(oe(e.attributes,t),this.emit("nodeAttributesUpdated",{type:"merge",key:a,attributes:e.attributes,data:t})),[a,!1]):(e=new this.NodeDataClass(a,t),this._nodes.set(a,e),this.emit("nodeAdded",{key:a,attributes:t}),[a,!0])}updateNode(a,t){if(t&&typeof t!="function")throw new W(`Graph.updateNode: invalid updater function. Expecting a function but got "${t}"`);a=""+a;let e=this._nodes.get(a);if(e){if(t){let i=e.attributes;e.attributes=t(i),this.emit("nodeAttributesUpdated",{type:"replace",key:a,attributes:e.attributes})}return[a,!1]}let r=t?t({}):{};return e=new this.NodeDataClass(a,r),this._nodes.set(a,e),this.emit("nodeAdded",{key:a,attributes:r}),[a,!0]}dropNode(a){a=""+a;let t=this._nodes.get(a);if(!t)throw new B(`Graph.dropNode: could not find the "${a}" node in the graph.`);let e;if(this.type!=="undirected"){for(let r in t.out){e=t.out[r];do Et(this,e),e=e.next;while(e)}for(let r in t.in){e=t.in[r];do Et(this,e),e=e.next;while(e)}}if(this.type!=="directed")for(let r in t.undirected){e=t.undirected[r];do Et(this,e),e=e.next;while(e)}this._nodes.delete(a),this.emit("nodeDropped",{key:a,attributes:t.attributes})}dropEdge(a){let t;if(arguments.length>1){let e=""+arguments[0],r=""+arguments[1];if(t=xe(this,e,r,this.type),!t)throw new B(`Graph.dropEdge: could not find the "${e}" -> "${r}" edge in the graph.`)}else if(a=""+a,t=this._edges.get(a),!t)throw new B(`Graph.dropEdge: could not find the "${a}" edge in the graph.`);return Et(this,t),this}dropDirectedEdge(a,t){if(arguments.length<2)throw new j("Graph.dropDirectedEdge: it does not make sense to try and drop a directed edge by key. What if the edge with this key is undirected? Use #.dropEdge for this purpose instead.");if(this.multi)throw new j("Graph.dropDirectedEdge: cannot use a {source,target} combo when dropping an edge in a MultiGraph since we cannot infer the one you want to delete as there could be multiple ones.");a=""+a,t=""+t;let e=xe(this,a,t,"directed");if(!e)throw new B(`Graph.dropDirectedEdge: could not find a "${a}" -> "${t}" edge in the graph.`);return Et(this,e),this}dropUndirectedEdge(a,t){if(arguments.length<2)throw new j("Graph.dropUndirectedEdge: it does not make sense to drop a directed edge by key. What if the edge with this key is undirected? Use #.dropEdge for this purpose instead.");if(this.multi)throw new j("Graph.dropUndirectedEdge: cannot use a {source,target} combo when dropping an edge in a MultiGraph since we cannot infer the one you want to delete as there could be multiple ones.");let e=xe(this,a,t,"undirected");if(!e)throw new B(`Graph.dropUndirectedEdge: could not find a "${a}" -> "${t}" edge in the graph.`);return Et(this,e),this}clear(){this._edges.clear(),this._nodes.clear(),this._resetInstanceCounters(),this.emit("cleared")}clearEdges(){let a=this._nodes.values(),t;for(;t=a.next(),t.done!==!0;)t.value.clear();this._edges.clear(),this._resetInstanceCounters(),this.emit("edgesCleared")}getAttribute(a){return this._attributes[a]}getAttributes(){return this._attributes}hasAttribute(a){return this._attributes.hasOwnProperty(a)}setAttribute(a,t){return this._attributes[a]=t,this.emit("attributesUpdated",{type:"set",attributes:this._attributes,name:a}),this}updateAttribute(a,t){if(typeof t!="function")throw new W("Graph.updateAttribute: updater should be a function.");let e=this._attributes[a];return this._attributes[a]=t(e),this.emit("attributesUpdated",{type:"set",attributes:this._attributes,name:a}),this}removeAttribute(a){return delete this._attributes[a],this.emit("attributesUpdated",{type:"remove",attributes:this._attributes,name:a}),this}replaceAttributes(a){if(!le(a))throw new W("Graph.replaceAttributes: provided attributes are not a plain object.");return this._attributes=a,this.emit("attributesUpdated",{type:"replace",attributes:this._attributes}),this}mergeAttributes(a){if(!le(a))throw new W("Graph.mergeAttributes: provided attributes are not a plain object.");return oe(this._attributes,a),this.emit("attributesUpdated",{type:"merge",attributes:this._attributes,data:a}),this}updateAttributes(a){if(typeof a!="function")throw new W("Graph.updateAttributes: provided updater is not a function.");return this._attributes=a(this._attributes),this.emit("attributesUpdated",{type:"update",attributes:this._attributes}),this}updateEachNodeAttributes(a,t){if(typeof a!="function")throw new W("Graph.updateEachNodeAttributes: expecting an updater function.");if(t&&!Vo(t))throw new W("Graph.updateEachNodeAttributes: invalid hints. Expecting an object having the following shape: {attributes?: [string]}");let e=this._nodes.values(),r,i;for(;r=e.next(),r.done!==!0;)i=r.value,i.attributes=a(i.key,i.attributes);this.emit("eachNodeAttributesUpdated",{hints:t||null})}updateEachEdgeAttributes(a,t){if(typeof a!="function")throw new W("Graph.updateEachEdgeAttributes: expecting an updater function.");if(t&&!Vo(t))throw new W("Graph.updateEachEdgeAttributes: invalid hints. Expecting an object having the following shape: {attributes?: [string]}");let e=this._edges.values(),r,i,o,s;for(;r=e.next(),r.done!==!0;)i=r.value,o=i.source,s=i.target,i.attributes=a(i.key,i.attributes,o.key,s.key,o.attributes,s.attributes,i.undirected);this.emit("eachEdgeAttributesUpdated",{hints:t||null})}forEachAdjacencyEntry(a){if(typeof a!="function")throw new W("Graph.forEachAdjacencyEntry: expecting a callback.");Zn(!1,!1,!1,this,a)}forEachAdjacencyEntryWithOrphans(a){if(typeof a!="function")throw new W("Graph.forEachAdjacencyEntryWithOrphans: expecting a callback.");Zn(!1,!1,!0,this,a)}forEachAssymetricAdjacencyEntry(a){if(typeof a!="function")throw new W("Graph.forEachAssymetricAdjacencyEntry: expecting a callback.");Zn(!1,!0,!1,this,a)}forEachAssymetricAdjacencyEntryWithOrphans(a){if(typeof a!="function")throw new W("Graph.forEachAssymetricAdjacencyEntryWithOrphans: expecting a callback.");Zn(!1,!0,!0,this,a)}nodes(){return Array.from(this._nodes.keys())}forEachNode(a){if(typeof a!="function")throw new W("Graph.forEachNode: expecting a callback.");let t=this._nodes.values(),e,r;for(;e=t.next(),e.done!==!0;)r=e.value,a(r.key,r.attributes)}findNode(a){if(typeof a!="function")throw new W("Graph.findNode: expecting a callback.");let t=this._nodes.values(),e,r;for(;e=t.next(),e.done!==!0;)if(r=e.value,a(r.key,r.attributes))return r.key}mapNodes(a){if(typeof a!="function")throw new W("Graph.mapNode: expecting a callback.");let t=this._nodes.values(),e,r,i=new Array(this.order),o=0;for(;e=t.next(),e.done!==!0;)r=e.value,i[o++]=a(r.key,r.attributes);return i}someNode(a){if(typeof a!="function")throw new W("Graph.someNode: expecting a callback.");let t=this._nodes.values(),e,r;for(;e=t.next(),e.done!==!0;)if(r=e.value,a(r.key,r.attributes))return!0;return!1}everyNode(a){if(typeof a!="function")throw new W("Graph.everyNode: expecting a callback.");let t=this._nodes.values(),e,r;for(;e=t.next(),e.done!==!0;)if(r=e.value,!a(r.key,r.attributes))return!1;return!0}filterNodes(a){if(typeof a!="function")throw new W("Graph.filterNodes: expecting a callback.");let t=this._nodes.values(),e,r,i=[];for(;e=t.next(),e.done!==!0;)r=e.value,a(r.key,r.attributes)&&i.push(r.key);return i}reduceNodes(a,t){if(typeof a!="function")throw new W("Graph.reduceNodes: expecting a callback.");if(arguments.length<2)throw new W("Graph.reduceNodes: missing initial value. You must provide it because the callback takes more than one argument and we cannot infer the initial value from the first iteration, as you could with a simple array.");let e=t,r=this._nodes.values(),i,o;for(;i=r.next(),i.done!==!0;)o=i.value,e=a(e,o.key,o.attributes);return e}nodeEntries(){let a=this._nodes.values();return{[Symbol.iterator](){return this},next(){let t=a.next();if(t.done)return t;let e=t.value;return{value:{node:e.key,attributes:e.attributes},done:!1}}}}export(){let a=new Array(this._nodes.size),t=0;this._nodes.forEach((r,i)=>{a[t++]=_c(i,r)});let e=new Array(this._edges.size);return t=0,this._edges.forEach((r,i)=>{e[t++]=Tc(this.type,i,r)}),{options:{type:this.type,multi:this.multi,allowSelfLoops:this.allowSelfLoops},attributes:this.getAttributes(),nodes:a,edges:e}}import(a,t=!1){if(a instanceof n)return a.forEachNode((l,u)=>{t?this.mergeNode(l,u):this.addNode(l,u)}),a.forEachEdge((l,u,d,c,f,h,v)=>{t?v?this.mergeUndirectedEdgeWithKey(l,d,c,u):this.mergeDirectedEdgeWithKey(l,d,c,u):v?this.addUndirectedEdgeWithKey(l,d,c,u):this.addDirectedEdgeWithKey(l,d,c,u)}),this;if(!le(a))throw new W("Graph.import: invalid argument. Expecting a serialized graph or, alternatively, a Graph instance.");if(a.attributes){if(!le(a.attributes))throw new W("Graph.import: invalid attributes. Expecting a plain object.");t?this.mergeAttributes(a.attributes):this.replaceAttributes(a.attributes)}let e,r,i,o,s;if(a.nodes){if(i=a.nodes,!Array.isArray(i))throw new W("Graph.import: invalid nodes. Expecting an array.");for(e=0,r=i.length;e<r;e++){o=i[e],Sc(o);let{key:l,attributes:u}=o;t?this.mergeNode(l,u):this.addNode(l,u)}}if(a.edges){let l=!1;if(this.type==="undirected"&&(l=!0),i=a.edges,!Array.isArray(i))throw new W("Graph.import: invalid edges. Expecting an array.");for(e=0,r=i.length;e<r;e++){s=i[e],Ec(s);let{source:u,target:d,attributes:c,undirected:f=l}=s,h;"key"in s?(h=t?f?this.mergeUndirectedEdgeWithKey:this.mergeDirectedEdgeWithKey:f?this.addUndirectedEdgeWithKey:this.addDirectedEdgeWithKey,h.call(this,s.key,u,d,c)):(h=t?f?this.mergeUndirectedEdge:this.mergeDirectedEdge:f?this.addUndirectedEdge:this.addDirectedEdge,h.call(this,u,d,c))}}return this}nullCopy(a){let t=new n(oe({},this._options,a));return t.replaceAttributes(oe({},this.getAttributes())),t}emptyCopy(a){let t=this.nullCopy(a);return this._nodes.forEach((e,r)=>{let i=oe({},e.attributes);e=new t.NodeDataClass(r,i),t._nodes.set(r,e)}),t}copy(a){if(a=a||{},typeof a.type=="string"&&a.type!==this.type&&a.type!=="mixed")throw new j(`Graph.copy: cannot create an incompatible copy from "${this.type}" type to "${a.type}" because this would mean losing information about the current graph.`);if(typeof a.multi=="boolean"&&a.multi!==this.multi&&a.multi!==!0)throw new j("Graph.copy: cannot create an incompatible copy by downgrading a multi graph to a simple one because this would mean losing information about the current graph.");if(typeof a.allowSelfLoops=="boolean"&&a.allowSelfLoops!==this.allowSelfLoops&&a.allowSelfLoops!==!0)throw new j("Graph.copy: cannot create an incompatible copy from a graph allowing self loops to one that does not because this would mean losing information about the current graph.");let t=this.emptyCopy(a),e=this._edges.values(),r,i;for(;r=e.next(),r.done!==!0;)i=r.value,as(t,"copy",!1,i.undirected,i.key,i.source.key,i.target.key,oe({},i.attributes));return t}toJSON(){return this.export()}toString(){return"[object Graph]"}inspect(){let a={};this._nodes.forEach((i,o)=>{a[o]=i.attributes});let t={},e={};this._edges.forEach((i,o)=>{let s=i.undirected?"--":"->",l="",u=i.source.key,d=i.target.key,c;i.undirected&&u>d&&(c=u,u=d,d=c);let f=`(${u})${s}(${d})`;o.startsWith("geid_")?this.multi&&(typeof e[f]>"u"?e[f]=0:e[f]++,l+=`${e[f]}. `):l+=`[${o}]: `,l+=f,t[l]=i.attributes});let r={};for(let i in this)this.hasOwnProperty(i)&&!jo.has(i)&&typeof this[i]!="function"&&typeof i!="symbol"&&(r[i]=this[i]);return r.attributes=this._attributes,r.nodes=a,r.edges=t,ye(r,"constructor",this.constructor),r}};typeof Symbol<"u"&&(te.prototype[Symbol.for("nodejs.util.inspect.custom")]=te.prototype.inspect);Dc.forEach(n=>{["add","merge","update"].forEach(a=>{let t=n.name(a),e=a==="add"?as:Cc;n.generateKey?te.prototype[t]=function(r,i,o){return e(this,t,!0,(n.type||this.type)==="undirected",null,r,i,o,a==="update")}:te.prototype[t]=function(r,i,o,s){return e(this,t,!1,(n.type||this.type)==="undirected",r,i,o,s,a==="update")}})});Od(te);Kd(te);hc(te);xc(te);var Qn=class extends te{constructor(a){let t=oe({type:"directed"},a);if("multi"in t&&t.multi!==!1)throw new W("DirectedGraph.from: inconsistent indication that the graph should be multi in given options!");if(t.type!=="directed")throw new W('DirectedGraph.from: inconsistent "'+t.type+'" type in given options!');super(t)}},Jn=class extends te{constructor(a){let t=oe({type:"undirected"},a);if("multi"in t&&t.multi!==!1)throw new W("UndirectedGraph.from: inconsistent indication that the graph should be multi in given options!");if(t.type!=="undirected")throw new W('UndirectedGraph.from: inconsistent "'+t.type+'" type in given options!');super(t)}},ea=class extends te{constructor(a){let t=oe({multi:!0},a);if("multi"in t&&t.multi!==!0)throw new W("MultiGraph.from: inconsistent indication that the graph should be simple in given options!");super(t)}},Jt=class extends te{constructor(a){let t=oe({type:"directed",multi:!0},a);if("multi"in t&&t.multi!==!0)throw new W("MultiDirectedGraph.from: inconsistent indication that the graph should be simple in given options!");if(t.type!=="directed")throw new W('MultiDirectedGraph.from: inconsistent "'+t.type+'" type in given options!');super(t)}},ta=class extends te{constructor(a){let t=oe({type:"undirected",multi:!0},a);if("multi"in t&&t.multi!==!0)throw new W("MultiUndirectedGraph.from: inconsistent indication that the graph should be simple in given options!");if(t.type!=="undirected")throw new W('MultiUndirectedGraph.from: inconsistent "'+t.type+'" type in given options!');super(t)}};function Dt(n){n.from=function(a,t){let e=oe({},a.options,t),r=new n(e);return r.import(a),r}}Dt(te);Dt(Qn);Dt(Jn);Dt(ea);Dt(Jt);Dt(ta);te.Graph=te;te.DirectedGraph=Qn;te.UndirectedGraph=Jn;te.MultiGraph=ea;te.MultiDirectedGraph=Jt;te.MultiUndirectedGraph=ta;te.InvalidArgumentsGraphError=W;te.NotFoundGraphError=B;te.UsageGraphError=j;export{Jt as MultiDirectedGraph,cd as Sigma,fd as extremityArrow,Ad as layerBorder,yd as layerPiechart,Ie as layerPlain,hd as pathCurved,ln as pathLine,un as pathLoop,Pt as sdfCircle};
