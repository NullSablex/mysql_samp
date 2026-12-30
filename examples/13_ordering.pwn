// 13_ordering.pwn - what is ordered, what is not, and what to use instead.
//
// mysql_query is FIFO per connection: each connection has one serial queue,
// so a statement starts only after the previous one on that connection has
// finished, and the callbacks arrive in the same order. mysql_pquery skips
// the queue and runs concurrently. Two connection ids are two queues.

#include <a_samp>
#include <mysql_samp>

#define MYSQL_HOST     "127.0.0.1"
#define MYSQL_USER     "samp"
#define MYSQL_PASSWORD "secret"
#define MYSQL_DATABASE "samp_server"

new g_MysqlConn = 0;

public OnGameModeInit()
{
    g_MysqlConn = mysql_connect(MYSQL_HOST, MYSQL_USER, MYSQL_PASSWORD, MYSQL_DATABASE);

    // FINE - same connection, so the INSERT runs after the CREATE finished.
    //
    //     mysql_query(g_MysqlConn, "CREATE TABLE stats (id INT, kills INT)");
    //     mysql_query(g_MysqlConn, "INSERT INTO stats VALUES (1, 0)");
    //
    // WRONG - mysql_pquery has no order: the INSERT may run first.
    //
    //     mysql_pquery(g_MysqlConn, "CREATE TABLE stats (id INT, kills INT)");
    //     mysql_pquery(g_MysqlConn, "INSERT INTO stats VALUES (1, 0)");

    // BETTER for schema work: the statements live in one file, still in
    // order, one connection, non-blocking, no callback needed.
    // The path is relative to the server root, not to scriptfiles/.
    mysql_query_file(g_MysqlConn, "schema.sql");
    return 1;
}

// RIGHT for writes that must succeed or fail together: a transaction runs its
// steps in order on one connection, and rolls back if any of them fails.
StorePurchase(playerid, itemid, price)
{
    new tx = mysql_transaction_new(g_MysqlConn);
    if (tx == 0)
        return 0;

    new query[192];

    mysql_format(g_MysqlConn, query, sizeof(query),
                 "UPDATE players SET money = money - %d WHERE id = %d", price, playerid);
    mysql_transaction_add(tx, query);

    mysql_format(g_MysqlConn, query, sizeof(query),
                 "INSERT INTO inventory (player_id, item_id) VALUES (%d, %d)", playerid, itemid);
    mysql_transaction_add(tx, query);

    // No callback here either: either both steps land, or neither does.
    mysql_transaction_execute(tx);
    return 1;
}

// RIGHT for a read whose result decides the next statement: chain it in the
// read's callback.
public OnQueryError(errorid, const error[], const callback[], const query[], connId)
{
    printf("[MySQL] error %d on '%s': %s", errorid, query, error);
    return 1;
}
