p='tests/support/publication_growth.rs'
s=open(p).read().replace('if index == 0 {','if index < 1024 {')
for k in ['save','select']:
 s=s.replace(k+'_queries.check_readiness();', k+'_queries.check_readiness();\n                println!("SAMPLE '+k+' {} {} {}", '+k+'_queries.total, '+k+'_queries.count("DELETE FROM shared_site_switches WHERE expires_at"), '+k+'_queries.count("DELETE FROM interactive_sessions WHERE expires_at"));')
open(p,'w').write(s)
