// Hand-authored, synthetic review examples. fixture_probe.py checks the native observations.
const fingerprints = {
  native:'336af0b21950dbf7043d8dab1fb19ef9f3f623e0aeccf94d4f867e81552aacd3',
  full: '048e128187703d2f77c6d600491d0fa000b8417e433079c399570ab16adeac19',
  limited: '953f478f1c11acc1cb84383ea1c58ba3471ac8adc0f687470cb41620d7c9942a',
  dense: 'da8415edaab1838afaa4e34d3e350a885063e4b70d65c75215dc27b5b7d2b728'
};
const tables = [
  {name:'Customer Accounts', pk:['Region','Account, no'], columns:[['Region','text'],['Account, no','bigint']]},
  {name:'notes', pk:['id'], columns:[['id','bigint']]},
  {name:'order_lines', pk:['order_id','line_no'], columns:[['order_id','bigint'],['line_no','smallint']]},
  {name:'orders', pk:['id'], columns:[['id','bigint'],['region','text'],['customer_no','bigint'],['carrier_code','text']]}
];
const relationships = [
  {name:'line_order_fk', source:'order_lines', schema:'dispatch', target:'orders', pairs:[['order_id','id']],
   definition:'FOREIGN KEY (order_id) REFERENCES dispatch.orders(id)'},
  {name:'orders_carrier_fk', source:'orders', schema:'freight', target:'carriers', pairs:[['carrier_code','code']],
   definition:'FOREIGN KEY (carrier_code) REFERENCES freight.carriers(code)'},
  {name:'orders_customer_fk', source:'orders', schema:'dispatch', target:'Customer Accounts', pairs:[['region','Region'],['customer_no','Account, no']],
   definition:'FOREIGN KEY (region, customer_no) REFERENCES dispatch."Customer Accounts"("Region", "Account, no")'}
];
function exampleData(scope) {
  if (scope === 'limited') return {
    tables:tables.filter(t => t.name === 'orders'),
    edges:relationships.filter(e => e.source==='orders').map(e => ({name:e.name, source:e.source, state:'hidden'}))
  };
  const result = {tables:[...tables],edges:[...relationships]};
  if (scope === 'native') result.edges=result.edges.map(e=>e.name==='orders_carrier_fk'
    ? {name:e.name,source:e.source,state:'native',definition:e.definition+' DEFERRABLE INITIALLY DEFERRED NOT VALID'} : e);
  if (scope === 'dense') for (let i=1;i<=8;i++) {
    const name = 'scan_' + String(i).padStart(2,'0');
    result.tables.push({name,pk:[],columns:[['order_id','bigint']]});
    result.edges.push({name:name+'_order_id_fkey',source:name,schema:'dispatch',target:'orders',pairs:[['order_id','id']],
      definition:'FOREIGN KEY (order_id) REFERENCES dispatch.orders(id)'});
  }
  return result;
}
