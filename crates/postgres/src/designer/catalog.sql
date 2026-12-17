WITH entries(kind,name,definition,signature,ordinal) AS (
 SELECT 'table'::text,c.relname::text,obj_description(c.oid,'pg_class'),
   jsonb_build_array(c.reltype,c.relowner,c.relam,c.relpersistence,c.reltablespace,c.relreplident,
                     c.relrowsecurity,c.relforcerowsecurity,c.reloptions,c.relacl,c.reloftype),0
   FROM pg_class c WHERE c.oid=$1
 UNION ALL
 SELECT CASE WHEN a.attisdropped THEN 'dropped' ELSE 'column' END,a.attname::text,
   CASE WHEN NOT a.attisdropped THEN format_type(a.atttypid,a.atttypmod) END,
   jsonb_build_object('attribute',to_jsonb(a),'type',format_type(a.atttypid,a.atttypmod),
      'expression',pg_get_expr(d.adbin,d.adrelid,false),'default',to_jsonb(d),
      'comment',col_description(a.attrelid,a.attnum),
      'unvalidated',EXISTS (SELECT FROM pg_constraint nn WHERE nn.conrelid=a.attrelid AND nn.contype='n'
                            AND nn.conkey[1]=a.attnum AND NOT nn.convalidated)),a.attnum::int
 FROM pg_attribute a LEFT JOIN pg_attrdef d ON (d.adrelid,d.adnum)=(a.attrelid,a.attnum)
 WHERE a.attrelid=$1 AND a.attnum>0
 UNION ALL
 SELECT 'constraint',k.conname::text,pg_get_constraintdef(k.oid,false),
   jsonb_build_array(to_jsonb(k),obj_description(k.oid,'pg_constraint')),0
 FROM pg_constraint k WHERE k.conrelid=$1
 UNION ALL
 SELECT 'index',c.relname::text,pg_get_indexdef(c.oid),
   jsonb_build_array(to_jsonb(i),c.relowner,c.relam,c.reltablespace,c.reloptions,
      obj_description(c.oid,'pg_class'),
      (SELECT jsonb_agg(jsonb_build_array(a.attnum,a.attstattarget,a.attoptions,col_description(a.attrelid,a.attnum)) ORDER BY a.attnum)
       FROM pg_attribute a WHERE a.attrelid=c.oid AND a.attnum>0)),0
 FROM pg_index i JOIN pg_class c ON c.oid=i.indexrelid WHERE i.indrelid=$1
 UNION ALL
 SELECT 'trigger',g.tgname::text,pg_get_triggerdef(g.oid,false),
   jsonb_build_array(to_jsonb(g),obj_description(g.oid,'pg_trigger')),0
 FROM pg_trigger g WHERE g.tgrelid=$1
 UNION ALL
 SELECT 'rule',r.rulename::text,pg_get_ruledef(r.oid,false),
   jsonb_build_array(to_jsonb(r),obj_description(r.oid,'pg_rewrite')),0
 FROM pg_rewrite r WHERE r.ev_class=$1
 UNION ALL
 SELECT 'policy',p.polname::text,concat_ws(' ',p.polcmd::text,pg_get_expr(p.polqual,p.polrelid),pg_get_expr(p.polwithcheck,p.polrelid)),
   jsonb_build_array(to_jsonb(p),obj_description(p.oid,'pg_policy')),0
 FROM pg_policy p WHERE p.polrelid=$1
 UNION ALL
 SELECT 'statistics',s.stxname::text,pg_get_statisticsobjdef(s.oid),
   jsonb_build_array(to_jsonb(s),obj_description(s.oid,'pg_statistic_ext')),0
 FROM pg_statistic_ext s WHERE s.stxrelid=$1
 UNION ALL
 SELECT 'owned sequence',sq.relname::text,
   format('AS %s INCREMENT BY %s MINVALUE %s MAXVALUE %s START WITH %s CACHE %s %s',
     format_type(s.seqtypid,NULL),s.seqincrement,s.seqmin,s.seqmax,s.seqstart,s.seqcache,
     CASE WHEN s.seqcycle THEN 'CYCLE' ELSE 'NO CYCLE' END),
   jsonb_build_array(to_jsonb(s),sq.relnamespace,sq.relowner,sq.relacl,e.refobjsubid,e.deptype,
     obj_description(sq.oid,'pg_class')),0
 FROM pg_depend e JOIN pg_class sq ON sq.oid=e.objid JOIN pg_sequence s ON s.seqrelid=sq.oid
 WHERE e.classid='pg_class'::regclass AND e.refclassid='pg_class'::regclass
   AND e.refobjid=$1 AND e.refobjsubid>0 AND e.deptype IN ('a','i')
 UNION ALL
 SELECT 'security label',s.provider,s.label,to_jsonb(s),s.objsubid
 FROM pg_seclabel s WHERE s.classoid='pg_class'::regclass AND s.objoid=$1
)
SELECT kind,name,
 CASE WHEN octet_length(coalesce(definition,''))<=$2 THEN coalesce(definition,'') END,
 CASE WHEN octet_length(signature::text)<=$2 THEN signature::text END,ordinal
FROM entries ORDER BY kind COLLATE "C",ordinal,name COLLATE "C" LIMIT 1025
