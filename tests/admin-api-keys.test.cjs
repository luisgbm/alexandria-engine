const {test}=require("node:test");
const assert=require("node:assert/strict");
const vm=require("node:vm");
const source=require("node:fs").readFileSync(require("node:path").join(__dirname,"../admin/admin.js"),"utf8");

test("API keys are revealed once, cleared on close and revoked only after confirmation",async()=>{
  const nodes={};
  const node=()=>({
    children:[],append(...items){this.children.push(...items)},replaceChildren(){this.children=[]},
    setAttribute(){},addEventListener(event,fn){this[event+"Listener"]=fn},
    showModal(){this.open=true},close(){this.open=false;this.closeListener()}
  });
  const get=id=>nodes[id]??=node();
  let confirmed=false,keys=[],copied;
  const context=vm.createContext({
    $:get,document:{createElement:node},location:{pathname:"/security/"},
    navigator:{clipboard:{writeText:async value=>{copied=value}}},
    confirm:()=>confirmed,busy:(_,action)=>action(),refreshAfterSuccess:(_,refresh)=>refresh(),
    api:async(path,options={})=>{
      if(options.method==="DELETE"){
        assert.equal(path,"/api/keys/key-id");
        keys=[];
        return {};
      }
      assert.equal(path,"/api/keys");
      if(options.method==="POST"){
        keys=[{id:"key-id",name:JSON.parse(options.body).name,created_at:1700000000}];
        return {id:"key-id",token:"secret-value"};
      }
      return {keys};
    }
  });
  vm.runInContext(source.slice(source.indexOf("  function clearApiSecret"),source.indexOf("  let keyToRemove")),context);
  get("api-key-name").value="Editor";
  await get("api-key-form").onsubmit({preventDefault(){},submitter:node()});
  assert.equal(get("api-key-dialog").open,true);
  await get("copy-api-key").onclick();
  assert.equal(copied,"secret-value");
  get("api-key-dialog").close();
  assert.equal(get("api-secret").value,"");
  const [label,revoke]=get("api-key-list").children[0].children;
  assert.match(label.textContent,/Editor/);
  assert.doesNotMatch(label.textContent,/secret-value/);
  await revoke.onclick();
  assert.equal(keys.length,1);
  confirmed=true;
  await revoke.onclick();
  assert.equal(keys.length,0);
  assert.equal(get("api-key-empty").hidden,false);
});
