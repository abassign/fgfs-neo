# Corpo di funzione con locali: è la forma in cui girano gli script veri
# (`setlistener(…, func() { … })`, timer, procedure dell'aereo). Qui la lettura
# e la scrittura dei locali sono **slot** risolti al parse, non confronti di nomi.
var lavoro = func(giri) {
  var totale = 0;
  var i = 0;
  while (i < giri) {
    var j = 0;
    while (j < 100) { totale += (i * j) > 1000 ? 1 : 2; j += 1; }
    i += 1;
  }
  return totale;
}
print(lavoro(3000));
